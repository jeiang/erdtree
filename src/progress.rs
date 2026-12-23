use crate::context::Context;
use std::{
    io::{self, Write},
    panic,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, RecvTimeoutError, SyncSender},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

/// How often the indicator redraws the entry count.
const REFRESH: Duration = Duration::from_millis(50);

/// Saves the cursor position (DECSC) and hides the cursor.
const SAVE_AND_HIDE: &[u8] = b"\x1b7\x1b[?25l";

/// Restores the cursor position saved by [`SAVE_AND_HIDE`] (DECRC).
const RESTORE: &[u8] = b"\x1b8";

/// Clears the line, restores the saved cursor position and shows the cursor.
const CLEAR_AND_SHOW: &[u8] = b"\x1b[2K\x1b8\x1b[?25h";

/// Exit status after an interrupt: 128 + `SIGINT`, as a shell reports it.
const INTERRUPTED: i32 = 130;

/// Whether the terminal shows the indicator and the hidden cursor, so that the interrupt handler
/// must restore it. A signal handler can only read an atomic.
static DRAWN: AtomicBool = AtomicBool::new(false);

/// What the indicator has done to the terminal.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Terminal {
    /// Nothing written and no interrupt handler: the walk has not outlasted one [`REFRESH`].
    Untouched,
    /// The handler is installed, the cursor position saved and the cursor hidden.
    Drawn,
    /// The line is cleared and the cursor shown again; nothing is drawn any more.
    Restored,
}

/// Responsible for displying the progress indicator. This struct will be owned by a separate
/// thread that is responsible for displaying the progress text whereas the [`IndicatorHandle`]
/// is how the outside world will interact with it.
pub struct Indicator {
    count: u64,
    terminal: Terminal,
}

/// How the outside world stops the [`Indicator`] thread and feeds it the number of entries
/// indexed so far.
pub struct IndicatorHandle {
    thread: Option<JoinHandle<Result<(), Error>>>,
    stop: SyncSender<()>,
    /// Entries indexed so far; the walk increments it and the [`Indicator`] polls it.
    indexed: Arc<AtomicU64>,
}

/// Errors of the progress indicator: terminal I/O, registering the interrupt handler, or a
/// panic of its thread.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub enum Error {
    #[error("{0}")]
    Io(#[from] io::Error),

    #[error("Failed to set interrupt handler: {0}")]
    Interrupt(io::Error),

    #[error("The progress indicator thread panicked")]
    Panicked,
}

impl IndicatorHandle {
    pub fn indexed(&self) -> &AtomicU64 {
        &self.indexed
    }

    /// Stops the [`Indicator`] and waits until the terminal is restored. Output may be written to
    /// stdout only afterwards.
    pub fn finish(mut self) -> Result<(), Error> {
        self.stop()
    }

    fn stop(&mut self) -> Result<(), Error> {
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        // Fails only if the thread has already returned with an error, which `join` reports.
        let _ = self.stop.send(());
        thread.join().map_err(|_e| Error::Panicked)?
    }
}

impl Drop for IndicatorHandle {
    /// Makes sure the [`Indicator`] thread is torn down, and thus the cursor restored, even when
    /// the owner unwinds from a panic or returns early.
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

impl Drop for Indicator {
    /// Once the cursor is hidden, always restore the terminal, including when the owning thread
    /// fails with an error or panics.
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

impl Indicator {
    /// Initializes an [`Indicator`] returning an [`IndicatorHandle`] if a progress indicator is
    /// enabled via [`Context`]. The interrupt handler is registered, and the terminal touched,
    /// only once the walk outlasts one [`REFRESH`] tick; failing to register the handler is then
    /// reported by [`IndicatorHandle::finish`].
    pub fn maybe_init(ctx: &Context) -> Option<IndicatorHandle> {
        if !ctx.stdout_is_tty || ctx.no_progress {
            return None;
        }

        Some(Self::measure())
    }

    /// Spawns the thread that owns the [`Indicator`] and redraws the count every [`REFRESH`]
    /// until it is told to stop.
    fn measure() -> IndicatorHandle {
        let (stop, rx) = mpsc::sync_channel(1);
        let indexed = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&indexed);

        let thread = thread::spawn(move || {
            let mut indicator = Self {
                count: 0,
                terminal: Terminal::Untouched,
            };

            // The handle sends before it drops the sender, so a disconnect is only a fallback.
            while rx.recv_timeout(REFRESH) == Err(RecvTimeoutError::Timeout) {
                let count = counter.load(Ordering::Relaxed);
                if count != indicator.count {
                    indicator.index(count)?;
                }
            }

            indicator.finish()
        });

        IndicatorHandle {
            thread: Some(thread),
            stop,
            indexed,
        }
    }

    /// Draws `count`. The first draw installs the interrupt handler, then saves the cursor
    /// position and hides the cursor. A `SIGINT` before that meets the default handler, and the
    /// terminal is untouched; one during the first write of the escapes may leave the cursor
    /// hidden.
    fn index(&mut self, count: u64) -> Result<(), Error> {
        if self.terminal == Terminal::Restored {
            return Ok(());
        }

        let mut stdout = io::stdout().lock();

        if self.terminal == Terminal::Untouched {
            interrupt::install().map_err(Error::Interrupt)?;
            restore_on_panic();
            stdout.write_all(SAVE_AND_HIDE)?;
            stdout.flush()?;
            self.terminal = Terminal::Drawn;
            DRAWN.store(true, Ordering::Release);
        }

        self.count = count;
        write!(stdout, "Indexing {count} files...")?;
        stdout.write_all(RESTORE)?;
        stdout.flush()?;
        Ok(())
    }

    /// Clears the indicator and shows the cursor again, unless nothing was ever drawn. The
    /// handler may restore the terminal a second time meanwhile, which changes nothing.
    fn finish(&mut self) -> Result<(), Error> {
        if self.terminal == Terminal::Drawn {
            self.terminal = Terminal::Restored;
            restore(&mut io::stdout().lock())?;
            DRAWN.store(false, Ordering::Release);
        }
        Ok(())
    }
}

/// Clears the indicator line and shows the cursor at the position saved before the first draw.
fn restore(stdout: &mut impl Write) -> io::Result<()> {
    stdout.write_all(CLEAR_AND_SHOW)?;
    stdout.flush()
}

/// Makes a panic restore the terminal before it is reported: a release build aborts then, without
/// dropping the [`Indicator`].
fn restore_on_panic() {
    let report = panic::take_hook();

    panic::set_hook(Box::new(move |info| {
        // Several threads may panic: a second restore would move the cursor over the first report.
        if DRAWN.swap(false, Ordering::AcqRel) {
            let _ = restore(&mut io::stdout().lock());
        }
        report(info);
    }));
}

/// The handler of `SIGINT` (Ctrl-C): restores the terminal if the indicator is drawn, then exits
/// with [`INTERRUPTED`].
#[cfg(unix)]
mod interrupt {
    use super::{CLEAR_AND_SHOW, DRAWN, INTERRUPTED};
    use std::{io, sync::atomic::Ordering};

    /// Runs in signal context, so it only reads an atomic and calls `write` and `_exit`, which
    /// are async-signal-safe.
    extern "C" fn handle(_signal: libc::c_int) {
        if DRAWN.load(Ordering::Acquire) {
            // SAFETY: the buffer is a static byte string of the given length.
            let _ = unsafe {
                libc::write(
                    libc::STDOUT_FILENO,
                    CLEAR_AND_SHOW.as_ptr().cast(),
                    CLEAR_AND_SHOW.len(),
                )
            };
        }
        // SAFETY: `_exit` ends the process without running anything else.
        unsafe { libc::_exit(INTERRUPTED) }
    }

    pub fn install() -> io::Result<()> {
        // SAFETY: `action` is fully initialized before `sigaction` reads it, and `handle` has
        // the signature of a plain signal handler.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handle as extern "C" fn(libc::c_int) as libc::sighandler_t;
            libc::sigemptyset(&raw mut action.sa_mask);
            action.sa_flags = libc::SA_RESTART;
            if libc::sigaction(libc::SIGINT, &raw const action, std::ptr::null_mut()) != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

/// The handler of Ctrl-C and Ctrl-Break: restores the terminal if the indicator is drawn, then
/// exits with [`INTERRUPTED`]. Windows runs it on a thread of its own.
#[cfg(windows)]
mod interrupt {
    use super::{DRAWN, INTERRUPTED, restore};
    use std::{io, sync::atomic::Ordering};
    use windows_sys::{
        Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler},
        core::BOOL,
    };

    unsafe extern "system" fn handle(event: u32) -> BOOL {
        if event != CTRL_C_EVENT && event != CTRL_BREAK_EVENT {
            return 0;
        }
        if DRAWN.load(Ordering::Acquire) {
            let _ = restore(&mut io::stdout().lock());
        }
        std::process::exit(INTERRUPTED)
    }

    pub fn install() -> io::Result<()> {
        // SAFETY: `handle` has the signature of a handler routine and lives for the process.
        if unsafe { SetConsoleCtrlHandler(Some(handle), 1) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
