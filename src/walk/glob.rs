//! Globs as ignore files have them. The syntax is git's, and as in the `ignore` crate `{a,b}`
//! stands for `a` or `b`.
//!
//! Most globs cannot match an entry, as its name lacks a [`pair`] of bytes that they need, and most
//! others are settled by the first and last bytes. For the rest, [`follow`] tries all ways through
//! the glob at once, so that no ignore file can make it recurse or take exponential time.

use std::{
    mem,
    ops::Range,
    path::{Path, PathBuf},
};

/// A glob that does not parse.
#[derive(Debug, thiserror::Error)]
#[error("error parsing glob '{glob}': {reason}")]
pub struct Error {
    glob: String,
    reason: Reason,
}

#[derive(Debug, thiserror::Error)]
enum Reason {
    #[error("unclosed character class; missing ']'")]
    UnclosedClass,

    #[error("invalid range; '{0}' > '{1}'")]
    InvalidRange(char, char),

    #[error("unopened alternate group; missing '{{' (maybe escape '}}' with '[}}]'?)")]
    UnopenedGroup,

    #[error("unclosed alternate group; missing '}}' (maybe escape '{{' with '[{{]'?)")]
    UnclosedGroup,

    #[error("dangling '\\'")]
    DanglingEscape,
}

/// How globs are read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Syntax {
    pub ignore_case: bool,
    /// Whether a `[` without its `]` stands for itself, as in ignore files, or is an error.
    pub unclosed_class: bool,
}

/// A set of bytes.
type Set = Box<[bool; 256]>;

/// A step of a glob.
#[derive(Debug)]
enum Op {
    Byte(u8),
    /// One of these bytes.
    Class(Set),
    /// Any byte but `/`.
    Any,
    /// Any number of bytes but `/`.
    Star,
    /// Any number of bytes.
    Deep,
    /// Goes on both with the next step and that many steps further.
    Fork(usize),
    /// Goes on that many steps further.
    Jump(usize),
}

impl Op {
    const fn is_single(&self) -> bool {
        matches!(self, Self::Byte(_) | Self::Class(_) | Self::Any)
    }

    /// Whether this step takes just `byte`.
    fn takes(&self, byte: u8) -> bool {
        match self {
            Self::Byte(wanted) => *wanted == byte,
            Self::Class(set) => set[usize::from(byte)],
            Self::Any => byte != b'/',
            _ => false,
        }
    }
}

/// Whether the steps `ops` match all of `text`.
fn matches(mut ops: &[Op], mut text: &[u8]) -> bool {
    // The steps that take a single byte at either end decide about most names.
    while let Some((op, rest)) = ops.split_first()
        && op.is_single()
    {
        match text.split_first() {
            Some((&byte, behind)) if op.takes(slash(byte)) => (ops, text) = (rest, behind),
            _ => return false,
        }
    }
    // The `/` of a `**/` is optional.
    while let Some((op, rest)) = ops.split_last()
        && op.is_single()
        && !op.takes(b'/')
    {
        match text.split_last() {
            Some((&byte, before)) if op.takes(slash(byte)) => (ops, text) = (rest, before),
            _ => return false,
        }
    }

    match ops {
        [] => text.is_empty(),
        [Op::Star] => !text.iter().any(|&byte| slash(byte) == b'/'),
        _ => follow(ops, text),
    }
}

/// Whether one of the ways through `ops` takes all of `text`.
fn follow(ops: &[Op], text: &[u8]) -> bool {
    // A bit for each step to go on with, and one for the end.
    let words = ops.len() / 64 + 1;
    let mut small = [0; 4];
    let mut large;
    let bits: &mut [u64] = if words <= 2 {
        &mut small[..2 * words]
    } else {
        large = vec![0; 2 * words];
        &mut large
    };
    let (mut now, mut next) = bits.split_at_mut(words);
    let add = |steps: &mut [u64], at: usize| steps[at / 64] |= 1 << (at % 64);
    add(now, 0);

    for byte in text.iter().map(|&byte| Some(slash(byte))).chain([None]) {
        for word in 0..words {
            // What a step adds to `now` comes after it, so one pass reaches everything.
            while now[word] != 0 {
                let at = 64 * word + now[word].trailing_zeros() as usize;
                now[word] &= now[word] - 1;

                match (ops.get(at), byte) {
                    (None, None) => return true,
                    (Some(Op::Jump(steps)), _) => add(now, at + steps),
                    (Some(Op::Fork(steps)), _) => {
                        add(now, at + 1);
                        add(now, at + steps);
                    },
                    (Some(Op::Star), _) => {
                        add(now, at + 1);
                        if byte.is_some_and(|byte| byte != b'/') {
                            add(next, at);
                        }
                    },
                    (Some(Op::Deep), _) => {
                        add(now, at + 1);
                        add(next, at);
                    },
                    (Some(op), Some(byte)) if op.takes(byte) => add(next, at + 1),
                    _ => {},
                }
            }
        }

        if next.iter().all(|&steps| steps == 0) {
            return false;
        }
        mem::swap(&mut now, &mut next);
    }

    false
}

/// `byte` of a path, with `/` for every separator, as in globs.
const fn slash(byte: u8) -> u8 {
    if cfg!(windows) && byte == b'\\' {
        b'/'
    } else {
        byte
    }
}

/// A group `{a,b}` that is being read.
struct Group {
    /// The `Fork` before the current alternative.
    fork: usize,
    /// The `Fork` before the last complete alternative.
    last: Option<usize>,
    /// The `Jump`s behind the complete alternatives.
    jumps: Vec<usize>,
}

/// Appends the steps of `glob` to `ops`. Returns where those behind its last group start.
fn compile(glob: &str, syntax: Syntax, ops: &mut Vec<Op>) -> Result<usize, Reason> {
    let bytes = glob.as_bytes();
    let literal = |byte: u8| {
        if syntax.ignore_case && byte.is_ascii_alphabetic() {
            let mut set = Box::new([false; 256]);
            set[usize::from(byte.to_ascii_lowercase())] = true;
            set[usize::from(byte.to_ascii_uppercase())] = true;
            Op::Class(set)
        } else {
            Op::Byte(byte)
        }
    };

    let mut groups: Vec<Group> = vec![];
    let mut behind_groups = ops.len();
    let mut has_unclosed_class = false;
    // Where the glob starts, or the current alternative.
    let mut start = 0;
    let mut at = 0;

    while let Some(&byte) = bytes.get(at) {
        let from = at;
        at += 1;

        match byte {
            b'?' => ops.push(Op::Any),
            b'*' => {
                at += bytes[at..].iter().take_while(|&&b| b == b'*').count();
                let several = at - from > 1;
                let behind_slash = from > 0 && bytes[from - 1] == b'/';

                match bytes.get(at) {
                    // Any directories, or none.
                    Some(b'/') if several && (behind_slash || from == start) => {
                        ops.extend([Op::Fork(3), Op::Deep, Op::Byte(b'/')]);
                        at += 1;
                    },
                    None if several && (behind_slash || from == 0) => ops.push(Op::Deep),
                    Some(b',' | b'}') if several && behind_slash && !groups.is_empty() => {
                        ops.push(Op::Deep);
                    },
                    _ => ops.push(Op::Star),
                }
            },
            b'[' if !has_unclosed_class => match class(&glob[at..], syntax.ignore_case)? {
                Some((set, len)) => {
                    ops.push(Op::Class(set));
                    at += len;
                },
                None if syntax.unclosed_class => {
                    ops.push(Op::Byte(b'['));
                    has_unclosed_class = true;
                },
                None => return Err(Reason::UnclosedClass),
            },
            b'{' => {
                groups.push(Group {
                    fork: ops.len(),
                    last: None,
                    jumps: vec![],
                });
                ops.push(Op::Fork(1));
                start = at;
            },
            b',' if groups.is_empty() => ops.push(Op::Byte(b',')),
            b',' | b'}' => {
                let mut group = groups.pop().ok_or(Reason::UnopenedGroup)?;
                if ops.len() == group.fork + 1 {
                    // An empty alternative counts for nothing.
                    ops.pop();
                } else {
                    group.jumps.push(ops.len());
                    ops.push(Op::Jump(0));
                    ops[group.fork] = Op::Fork(ops.len() - group.fork);
                    group.last = Some(group.fork);
                }

                if byte == b',' {
                    group.fork = ops.len();
                    ops.push(Op::Fork(1));
                    groups.push(group);
                    start = at;
                } else {
                    behind_groups = ops.len();
                    if let Some(last) = group.last {
                        ops[last] = Op::Fork(1);
                    }
                    for jump in group.jumps {
                        ops[jump] = Op::Jump(behind_groups - jump);
                    }
                }
            },
            b'\\' => {
                ops.push(literal(*bytes.get(at).ok_or(Reason::DanglingEscape)?));
                at += 1;
            },
            _ => ops.push(literal(byte)),
        }
    }

    if groups.is_empty() {
        Ok(behind_groups)
    } else {
        Err(Reason::UnclosedGroup)
    }
}

/// Reads the character class whose `[` is right before `text`, and returns it with its length. It
/// holds bytes, so a character beyond ASCII adds all of its own, and never `/`.
fn class(text: &str, ignore_case: bool) -> Result<Option<(Set, usize)>, Reason> {
    let mut set = Box::new([false; 256]);
    let negated = text.starts_with(['!', '^']);
    let first = usize::from(negated);
    // A character and its last byte: the one before, unless it ended a range, and the start of the
    // current range.
    let mut before = None;
    let mut range = None;

    for (at, c) in text.char_indices().skip(first) {
        if c == '-' && before.is_some() {
            range = before.take();
            continue;
        }

        if at > first && c == ']' {
            set[usize::from(b'-')] |= range.is_some();
            if ignore_case {
                for (lower, upper) in (b'a'..=b'z').zip(b'A'..=b'Z') {
                    let (lower, upper) = (usize::from(lower), usize::from(upper));
                    set[lower] |= set[upper];
                    set[upper] = set[lower];
                }
            }
            for has in &mut *set {
                *has ^= negated;
            }
            set[usize::from(b'/')] = false;
            return Ok(Some((set, at + 1)));
        }

        let mut buf = [0; 4];
        let bytes = c.encode_utf8(&mut buf).as_bytes();
        for &byte in bytes {
            set[usize::from(byte)] = true;
        }
        if let Some((from, last)) = range.take() {
            if c < from {
                return Err(Reason::InvalidRange(from, c));
            }
            if c > from {
                set[last..=usize::from(bytes[0])].fill(true);
            }
        } else {
            before = Some((c, usize::from(bytes[bytes.len() - 1])));
        }
    }

    Ok(None)
}

/// Among the [`pair`]s, stands for being a directory.
const DIR: u64 = 1 << 63;

/// A bit for `first` right before `second` in a name, whose start and end count as `/`. Several
/// pairs share it.
const fn pair(first: u8, second: u8) -> u64 {
    let hash = u32::from_le_bytes([first, second, 0, 0]).wrapping_mul(0x9E37_79B1) >> 26;
    (1 << hash) >> 1
}

/// The [`pair`]s in every name that `ops` match, or some of them. The steps from `behind_groups` on
/// are behind all groups.
fn needs(ops: &[Op], behind_groups: usize) -> u64 {
    let mut pairs = 0;
    // The byte after the current step, if it is always the same one.
    let mut after = Some(b'/');

    for op in ops[behind_groups..].iter().rev() {
        let byte = match op {
            Op::Byte(byte) => Some(*byte),
            _ => None,
        };
        if let (Some(byte), Some(after)) = (byte, after) {
            pairs |= pair(byte, after);
        }
        // The name starts here or later.
        if matches!(op, Op::Byte(b'/') | Op::Deep | Op::Fork(_) | Op::Jump(_)) {
            return pairs;
        }
        after = byte;
    }

    if let Some(after) = after
        && behind_groups == 0
    {
        pairs |= pair(b'/', after);
    }

    pairs
}

/// An entry to compare with globs.
pub struct Subject<'a> {
    path: &'a [u8],
    name: &'a [u8],
    /// The [`pair`]s that the name does not have, and [`DIR`] if the entry is not a directory.
    lacks: u64,
}

impl<'a> Subject<'a> {
    pub fn new(path: &'a Path, is_dir: bool) -> Self {
        let path = path.as_os_str().as_encoded_bytes();
        let mut has = if is_dir { DIR } else { 0 };
        let mut start = path.len();
        let mut after = b'/';

        while let Some(&byte) = path[..start].last()
            && slash(byte) != b'/'
        {
            has |= pair(byte, after);
            after = byte;
            start -= 1;
        }

        Self {
            path,
            name: &path[start..],
            lacks: !(has | pair(b'/', after)),
        }
    }
}

/// The globs of an ignore file, or some written the same way. The last one that matches an entry
/// decides.
#[derive(Debug, Default)]
pub struct Globs {
    syntax: Syntax,
    /// The directory that globs with a slash start at, with a separator at the end.
    root: PathBuf,
    /// What a name needs to match each glob.
    needs: Vec<u64>,
    globs: Vec<Glob>,
    /// The steps of all globs.
    ops: Vec<Op>,
}

#[derive(Debug)]
struct Glob {
    ops: Range<usize>,
    /// Whether it matches the path from the root on, or just the name.
    is_path: bool,
    /// Whether it ignores entries. With `!`, it does the opposite.
    ignores: bool,
}

impl Globs {
    pub fn new(root: &Path, syntax: Syntax) -> Self {
        Self {
            syntax,
            root: root.join(""),
            ..Self::default()
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.globs.is_empty()
    }

    /// Adds the glob on a line of an ignore file, if there is one.
    pub fn add(&mut self, line: &str) -> Result<(), Error> {
        let line = if line.ends_with("\\ ") {
            line
        } else {
            line.trim_end()
        };
        if line.is_empty() || line.starts_with('#') {
            return Ok(());
        }

        let glob = line.strip_prefix('!').unwrap_or(line);
        let ignores = glob.len() == line.len();
        let rooted = glob.strip_prefix('/');
        let glob = rooted.unwrap_or(glob);
        let dir = glob.strip_suffix('/');
        let glob = dir.map_or(glob, |dir| dir.strip_suffix('\\').unwrap_or(dir));

        let start = self.ops.len();
        let behind_groups = compile(glob, self.syntax, &mut self.ops).map_err(|reason| {
            self.ops.truncate(start);
            Error {
                glob: line.to_owned(),
                reason,
            }
        })?;

        let needs = needs(&self.ops[start..], behind_groups - start);
        self.needs
            .push(if dir.is_some() { needs | DIR } else { needs });
        self.globs.push(Glob {
            ops: start..self.ops.len(),
            is_path: rooted.is_some() || glob.contains('/'),
            ignores,
        });

        Ok(())
    }

    /// Whether `entry` is ignored, if a glob matches it.
    pub fn verdict(&self, entry: &Subject<'_>) -> Option<bool> {
        let root = self.root.as_os_str().as_encoded_bytes();

        self.needs
            .iter()
            .zip(&self.globs)
            .rev()
            .filter(|(needs, _)| *needs & entry.lacks == 0)
            .map(|(_, glob)| glob)
            .find(|glob| {
                let text = if glob.is_path {
                    entry.path.strip_prefix(root).unwrap_or(entry.path)
                } else {
                    entry.name
                };
                matches(&self.ops[glob.ops.clone()], text)
            })
            .map(|glob| glob.ignores)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use ignore::{Match, gitignore::GitignoreBuilder};

    const ROOT: &str = "/r";

    fn globs(ignore_file: &str) -> Globs {
        let syntax = Syntax {
            unclosed_class: true,
            ..Syntax::default()
        };
        let mut globs = Globs::new(Path::new(ROOT), syntax);
        for line in ignore_file.lines() {
            let _ = globs.add(line);
        }
        globs
    }

    /// Random ignore files mean the same as to the `ignore` crate, errors included, except for what
    /// [`as_in_git`] lists.
    #[test]
    fn as_in_the_ignore_crate() {
        const PIECES: &[&str] = &[
            "a", "b", ".", "-", "é", "#", "!", ",", " ", "\\ ", "\\*", "\\", "*", "*", "**", "?",
            "/", "/", "/**", "**/", "/**/", "[ab]", "[!a]", "[a-c]", "[]-b]", "[a-]", "[a-é]", "{",
            "}", "{a,b}", "{,a}", "{a,b/c}", "{*.a,b}",
        ];
        const NAMES: &[&str] = &[
            "a", "b", "c", "ab", "abc", ".a", "a.b", "b.a", "-", "a-b", "é", "aé", "*", "{", "]",
            "#a", "!b", " ", "a ", ",",
        ];

        let mut state = 1_u64;
        let mut below = |n: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(state >> 33).unwrap() % n
        };

        let mut matched = 0;
        for i in 0..4000 {
            // Those of `--exclude` and the like are read more strictly.
            let is_file = i % 4 != 0;
            let mut theirs = GitignoreBuilder::new(ROOT);
            theirs.allow_unclosed_class(is_file);
            let mut ours = globs("");
            ours.syntax.unclosed_class = is_file;
            let mut lines = vec![];

            for _ in 0..=below(3) {
                let line: String = (0..=below(5))
                    .map(|_| PIECES[below(PIECES.len())])
                    .collect();
                let differs = ["***", "**/**", "**//", "\\/", "\\,", "\\{"]
                    .iter()
                    .any(|odd| line.contains(odd));
                // On Windows, the crate takes a `\` behind `**` for a separator.
                let separator = cfg!(windows) && line.contains("**\\");
                if differs || separator || line.trim_end() == "!" {
                    continue;
                }
                let error = theirs.add_line(None, &line).err().map(|e| e.to_string());
                assert_eq!(ours.add(&line).err().map(|e| e.to_string()), error);
                lines.push(line);
            }

            let theirs = theirs.build().unwrap();
            for _ in 0..10 {
                let names: Vec<_> = (0..=below(3)).map(|_| NAMES[below(NAMES.len())]).collect();
                if names.len() > 1 && lines.iter().any(|line| line.contains("[!")) {
                    continue;
                }
                let path = Path::new(ROOT).join(names.join("/"));
                let is_dir = below(3) == 0;
                let verdict = match theirs.matched(&path, is_dir) {
                    Match::None => None,
                    Match::Ignore(_) => Some(true),
                    Match::Whitelist(_) => Some(false),
                };
                matched += usize::from(verdict.is_some());
                assert_eq!(
                    ours.verdict(&Subject::new(&path, is_dir)),
                    verdict,
                    "{lines:?} on {names:?}, directory: {is_dir}"
                );
            }
        }
        assert!(matched > 2000, "{matched}");
    }

    /// Where the `ignore` crate differs from git.
    #[test]
    fn as_in_git() {
        for (ignore_file, path, verdict) in [
            ("/*[!b]c", "a/c", None),
            ("/*[+-0]c", "a/c", None),
            ("[a-c-e]", "-", Some(true)),
            ("/***", "a/b", Some(true)),
            ("a\n!", "a", Some(true)),
            ("**//", "a", None),
        ] {
            let path = Path::new(ROOT).join(path);
            let entry = Subject::new(&path, true);
            assert_eq!(globs(ignore_file).verdict(&entry), verdict, "{ignore_file}");
        }
    }

    /// Anyone may have written an ignore file.
    #[test]
    fn no_line_crashes_or_takes_long() {
        let groups = format!("{}a{}", "{".repeat(100_000), "}".repeat(100_000));
        let stars = "*a".repeat(100) + "b";
        let globs = globs(&format!("*.log\n{groups}\n{stars}\n!keep.log\n"));

        let long = "a".repeat(250);
        for (name, verdict) in [
            ("a.log", Some(true)),
            ("keep.log", Some(false)),
            ("a", Some(true)),
            (&long, None),
        ] {
            let path = Path::new(ROOT).join(name);
            assert_eq!(
                globs.verdict(&Subject::new(&path, false)),
                verdict,
                "{name}"
            );
        }
    }
}
