//! Small files of the kernel, one value each, and the directories where files
//! that the configuration names are.
use rustix::fs::OFlags;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// More than any attribute that is read here holds.
const MOST: u64 = 4096;

/// The directories of fonts, icons, languages and themes. What an earlier one has
/// counts.
#[derive(Clone, Default)]
pub struct Dirs(Vec<PathBuf>);

impl Dirs {
    pub fn new(dirs: impl IntoIterator<Item = PathBuf>) -> Dirs {
        Dirs(dirs.into_iter().collect())
    }

    /// The file of this name among those of a `kind`, such as "fonts". An
    /// absolute name stands for itself.
    pub fn find(&self, kind: &str, name: &str) -> Option<PathBuf> {
        self.0.iter().map(|dir| dir.join(kind).join(name)).find(|path| path.is_file())
    }

    /// The names of all files of a kind.
    pub fn list(&self, kind: &str) -> Vec<String> {
        let entries = self.0.iter().filter_map(|dir| dir.join(kind).read_dir().ok());
        let names = entries.flatten().flatten().map(|entry| entry.file_name());
        names.filter_map(|name| name.into_string().ok()).collect()
    }
}

/// The numbers of the entries of a directory that are named like "card0".
pub fn numbers(dir: &str, name: &str) -> Vec<u32> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let number =
        |entry: std::fs::DirEntry| entry.file_name().to_str()?.strip_prefix(name)?.parse().ok();
    let mut numbers: Vec<u32> = entries.filter_map(number).collect();
    numbers.sort_unstable();
    numbers
}

/// Opens a file to read. One that nobody writes to, such as a pipe, does not hold
/// up the program.
pub fn open(path: impl AsRef<Path>) -> io::Result<File> {
    let flags = OFlags::NONBLOCK.bits() as i32;
    File::options().read(true).custom_flags(flags).open(path)
}

/// All of a file, unless it is larger than `most`.
pub fn read(path: &Path, most: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open(path)?.take(most + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > most {
        return Err(io::Error::other("the file is too large"));
    }
    Ok(bytes)
}

/// Whether a name is what the pattern says, where "*" stands for any text. Not that of the
/// `glob` library, where "?" and "[" mean something too: names can have them.
pub fn matches(pattern: &str, name: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else { return pattern == name };
    let Some(mut left) = name.strip_prefix(start) else { return false };
    let mut parts: Vec<&str> = rest.split('*').collect();
    let end = parts.pop().unwrap_or_default();
    for part in parts {
        let Some(at) = left.find(part) else { return false };
        left = &left[at + part.len()..];
    }
    left.ends_with(end)
}

/// The first line without its end, or none when the file is missing or empty.
pub fn line(path: impl AsRef<Path>) -> Option<String> {
    let mut bytes = Vec::new();
    open(path).ok()?.take(MOST).read_to_end(&mut bytes).ok()?;
    first_line(&String::from_utf8_lossy(&bytes))
}

/// The same for a text.
pub fn first_line(text: &str) -> Option<String> {
    // The device tree ends its strings with a zero byte.
    let line = text.split(['\r', '\n', '\0']).next().unwrap_or_default().trim();
    (!line.is_empty()).then(|| line.to_owned())
}

pub fn number(path: impl AsRef<Path>) -> Option<i64> {
    line(path)?.parse().ok()
}

pub fn write(path: impl AsRef<Path>, value: &str) -> io::Result<()> {
    File::options().write(true).open(path)?.write_all(value.as_bytes())
}

/// The number at the start of a text, and what follows it: 12.5 and " V" from
/// "12.5 V". It can have an exponent, or be hexadecimal after "0x".
pub fn leading_number(text: &str) -> Option<(f64, &str)> {
    let text = text.trim_start();
    let digits = |from: usize| {
        let rest = text.as_bytes().get(from..).unwrap_or_default();
        from + rest.iter().take_while(|b| b.is_ascii_digit()).count()
    };
    let start = usize::from(text.starts_with(['+', '-']));
    if let Some(hex) = text[start..].strip_prefix("0x").or(text[start..].strip_prefix("0X")) {
        let end = hex.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(hex.len());
        if let Ok(number) = u64::from_str_radix(&hex[..end], 16) {
            let number = if text.starts_with('-') { -(number as f64) } else { number as f64 };
            return Some((number, &hex[end..]));
        }
    }
    let mut end = digits(start);
    if text[end..].starts_with('.') {
        end = digits(end + 1);
    }
    if text[end..].starts_with(['e', 'E']) {
        let sign = usize::from(text[end + 1..].starts_with(['+', '-']));
        let exponent = digits(end + 1 + sign);
        if exponent > end + 1 + sign {
            end = exponent;
        }
    }
    let number = text[..end].parse().ok().filter(|n: &f64| n.is_finite())?;
    Some((number, &text[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_patterns() {
        for (pattern, name) in [
            ("br0", "br0"),
            ("wg*", "wg0"),
            ("*", ""),
            ("*cpu*", "big-cpu-thermal"),
            ("*cpu*", "cpu"),
            ("a*b*c", "a1b2c"),
        ] {
            assert!(matches(pattern, name), "{pattern} {name}");
        }
        for (pattern, name) in
            [("br0", "br01"), ("wg*", "swg"), ("*x", "xy"), ("ab*ba", "aba"), ("", "a")]
        {
            assert!(!matches(pattern, name), "{pattern} {name}");
        }
    }

    #[test]
    fn reads_numbers() {
        for (text, number, rest) in [
            ("12.5 V", 12.5, " V"),
            (" 1.5e-05", 1.5e-5, ""),
            ("0x1F", 31.0, ""),
            ("-0x10", -16.0, ""),
            ("0-3", 0.0, "-3"),
            ("0x", 0.0, "x"),
            ("+3e", 3.0, "e"),
            ("-3e+", -3.0, "e+"),
            (".5", 0.5, ""),
            ("7.", 7.0, ""),
        ] {
            assert_eq!(leading_number(text), Some((number, rest)), "{text}");
        }
        for text in ["", "-", ".", "e5", "nan", "inf", "1e999", "V 1"] {
            assert_eq!(leading_number(text), None, "{text}");
        }
    }
}
