//! UTC offsets of the local time zone. The zone is loaded once and its immutable transition
//! table shared across render workers: unlike `localtime_r`, lookups neither lock libc's
//! global zone nor check macOS zone-change notifications.

use std::sync::LazyLock;
use tz::{TimeZone, TimeZoneSettings};

/// The UTC offset in seconds of the local time zone at `secs`.
pub fn local_offset(secs: i64) -> i32 {
    static ZONE: LazyLock<TimeZone> = LazyLock::new(current_zone);
    ZONE.find_local_time_type(secs).map_or_else(
        |_| {
            // After the last transition of an old TZif without a footer, tz-rs reports no local
            // time type; the last transition's offset still holds, as libc keeps it.
            let zone = ZONE.as_ref();
            zone.transitions().last().map_or(0, |last| {
                zone.local_time_types()[last.local_time_type_index()].ut_offset()
            })
        },
        tz::LocalTimeType::ut_offset,
    )
}

/// Where zone names are looked up.
const SETTINGS: TimeZoneSettings<'_> = TimeZoneSettings::new(
    &[
        "/usr/share/zoneinfo",
        "/share/zoneinfo",
        "/etc/zoneinfo",
        "/usr/share/lib/zoneinfo",
    ],
    TimeZoneSettings::DEFAULT_READ_FILE_FN,
);

/// The zone `TZ` names: a POSIX rule, a zone name or a path; UTC when `TZ` is empty; the system
/// zone (`/etc/localtime`) when `TZ` is unset or names nothing valid.
fn current_zone() -> TimeZone {
    let value = std::env::var("TZ").ok();
    if value.as_deref() == Some("") {
        return TimeZone::utc();
    }
    value
        .as_deref()
        .map_or_else(|| SETTINGS.parse_local(), |tz| SETTINGS.parse_posix_tz(tz))
        .or_else(|_| SETTINGS.parse_local())
        .unwrap_or_else(|_| TimeZone::utc())
}

#[cfg(test)]
mod test {
    use super::{SETTINGS, current_zone, local_offset};
    use std::process::Command;

    /// Name of the child test that compares with libc under the `TZ` it is given, as the test
    /// harness names it: the module path without the crate name.
    fn child() -> String {
        let (_crate, module) = module_path!().split_once("::").unwrap();
        format!("{module}::child_matches_libc")
    }

    /// Where the system zones are.
    const TZDB_LOCATION: &str = "/usr/share/zoneinfo";

    /// Instants compared with libc: 1971 to 2038, where libc implementations agree. macOS
    /// applies no POSIX rule before 1970 (so not the summer time a southern rule started in
    /// 1969 either), and after 2037 it misreads footers with negative transition times
    /// (America/Nuuk).
    const RANGE: std::ops::Range<i64> = 31_536_000..1 << 31;

    /// Random instants in [`RANGE`], and one each day at an hour that moves through the day.
    fn instants() -> Vec<i64> {
        let mut out = vec![RANGE.start, RANGE.end - 1];
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        for _ in 0..4000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            out.push(
                RANGE.start + i64::try_from(state >> 1).unwrap_or(0) % (RANGE.end - RANGE.start),
            );
        }
        out.extend((365..24_855).map(|day| day * 86_400 + day * 7 % 24 * 3600 + day % 3600));
        out
    }

    /// The UTC offset `localtime_r` gives at `secs`.
    fn libc_offset(secs: i64) -> i32 {
        // The type of `time` comes from `localtime_r`: naming `time_t` is deprecated on musl.
        #[allow(
            clippy::useless_conversion,
            reason = "`time_t` is 32 bits on some targets"
        )]
        let time = secs.try_into().unwrap();
        // SAFETY: `tm` is plain data that `localtime_r` fills; both pointers are valid.
        let tm = unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            assert!(!libc::localtime_r(&raw const time, &raw mut tm).is_null());
            tm
        };
        i32::try_from(tm.tm_gmtoff).unwrap()
    }

    /// Run by [`zones_match_libc`] in a child process with `TZ` set: libc reads `TZ` from the
    /// environment, which a test must not change in its own process. A `TZ` that names no
    /// valid zone must give the system zone, where libc would take UTC.
    #[test]
    #[ignore = "run by zones_match_libc with TZ set"]
    fn child_matches_libc() {
        let tz = std::env::var("TZ").ok();
        let valid = tz
            .as_deref()
            .is_none_or(|tz| tz.is_empty() || SETTINGS.parse_posix_tz(tz).is_ok());
        let system = SETTINGS.parse_local().ok();

        let mut instants = instants();
        // Include both sides of every recorded transition, not just sampled dates.
        let zone = current_zone();
        for transition in zone.as_ref().transitions() {
            let second = transition.unix_leap_time();
            instants.extend([second - 1, second, second + 1]);
        }

        for secs in instants.into_iter().filter(|secs| RANGE.contains(secs)) {
            let expected = if valid {
                libc_offset(secs)
            } else {
                system
                    .as_ref()
                    .and_then(|zone| zone.find_local_time_type(secs).ok())
                    .map_or(0, tz::LocalTimeType::ut_offset)
            };
            assert_eq!(local_offset(secs), expected, "TZ={tz:?} at {secs}");
        }
    }

    /// Every zone of the system database and POSIX rules give libc's offsets; invalid `TZ`
    /// strings give the system zone. Skipped without a zone database (build sandboxes).
    #[test]
    fn zones_match_libc() {
        let Ok(top) = std::fs::read_dir(TZDB_LOCATION) else {
            eprintln!("no zone database at {TZDB_LOCATION}");
            return;
        };
        drop(top);

        let mut values: Vec<String> = [
            "",
            "UTC",
            ":UTC",
            "/etc/localtime",
            ":America/Nuuk",
            "/usr/share/zoneinfo/America/Nuuk",
            "EST",
            "EST5EDT",
            "CET-1CEST,M3.5.0,M10.5.0/3",
            "<+0330>-3:30",
            "NZST-12NZDT,M9.5.0,M4.1.0/3",
            "this-zone-does-not-exist",
            ":this-zone-does-not-exist",
            "EST5EDT,M3.2.0/2,M11.1.0/2",
            "EST5EDT,J60/2,300/2",
            "EST5EDT,60/2,300/2",
            "<-02>2<-01>,M3.5.0/-1,M10.5.0/0",
        ]
        .map(String::from)
        .into();

        let mut stack = vec![std::path::PathBuf::from(TZDB_LOCATION)];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if std::fs::read(&path).unwrap().starts_with(b"TZif")
                    && let Ok(name) = path.strip_prefix(TZDB_LOCATION)
                {
                    values.push(name.to_string_lossy().into_owned());
                }
            }
        }

        let exe = std::env::current_exe().unwrap();
        let child = child();
        let mut unset = Command::new(&exe);
        unset
            .args([child.as_str(), "--exact", "--ignored", "--quiet"])
            .env_remove("TZ");
        let mut runs = vec![unset];
        for value in &values {
            let mut cmd = Command::new(&exe);
            cmd.args([child.as_str(), "--exact", "--ignored", "--quiet"])
                .env("TZ", value);
            runs.push(cmd);
        }

        let failed: Vec<_> = std::thread::scope(|s| {
            let handles: Vec<_> = runs
                .chunks_mut(64)
                .map(|chunk| {
                    s.spawn(move || {
                        chunk
                            .iter_mut()
                            .filter_map(|cmd| {
                                let out = cmd.output().unwrap();
                                let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
                                // A name that matches no test also exits successfully.
                                (!out.status.success() || !stdout.contains(" 1 passed;"))
                                    .then_some(stdout)
                            })
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap())
                .collect()
        });

        assert!(failed.is_empty(), "{failed:#?}");
    }
}
