//! Reads the header of a GGUF model file: the settings the model was made with,
//! such as its architecture, its name, how much context it was trained on and its
//! chat template. Tensors are never read.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

use anyhow::{Context, Result, bail};

const MAGIC: &[u8; 4] = b"GGUF";
/// Real headers hold a few dozen settings; the token lists are arrays, read past.
const MOST_KEYS: u64 = 100_000;
/// The longest text value kept. Chat templates are some tens of kilobytes.
const LONGEST_TEXT: u64 = 4 << 20;
/// Lists inside lists, as deep as a header may go; real files have none.
const DEEPEST_LIST: u32 = 4;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    Text(String),
    /// A list, of which only the length is kept.
    List(u64),
}

#[derive(Debug, Clone, Default)]
pub struct Header {
    pub version: u32,
    pub values: BTreeMap<String, Value>,
}

impl Header {
    pub fn text(&self, key: &str) -> Option<&str> {
        match self.values.get(key) {
            Some(Value::Text(s)) => Some(s),
            _ => None,
        }
    }

    pub fn number(&self, key: &str) -> Option<i64> {
        match self.values.get(key) {
            Some(Value::Int(n)) => Some(*n),
            _ => None,
        }
    }

    pub fn architecture(&self) -> Option<&str> {
        self.text("general.architecture").filter(|a| !a.is_empty())
    }

    /// A setting of the model's own architecture, such as `context_length`.
    pub fn arch_number(&self, key: &str) -> Option<i64> {
        self.number(&format!("{}.{key}", self.architecture()?))
    }

    /// True for the image-input part of a model (an "mmproj" file).
    pub fn is_image_part(&self) -> bool {
        self.architecture() == Some("clip") || self.text("general.type") == Some("mmproj")
    }
}

/// True when the file starts as a GGUF file does.
pub fn has_magic(path: &Path) -> bool {
    let mut start = [0u8; 4];
    File::open(path).and_then(|mut f| f.read_exact(&mut start)).is_ok() && &start == MAGIC
}

pub fn read_header(path: &Path) -> Result<Header> {
    let file = File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    let mut r = BufReader::with_capacity(1 << 20, file);
    read_from(&mut r).with_context(|| format!("{} is not a model file that can be read", path.display()))
}

fn read_from(r: &mut BufReader<File>) -> Result<Header> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic).context("it is too short")?;
    if &magic != MAGIC {
        bail!("it does not start like a GGUF file");
    }
    let version = u32_of(r)?;
    if !(2..=3).contains(&version) {
        bail!("it is GGUF version {version}, which this program does not read");
    }
    let _tensors = u64_of(r)?;
    let keys = u64_of(r)?;
    if keys > MOST_KEYS {
        bail!("its header claims {keys} settings");
    }
    let mut values = BTreeMap::new();
    for _ in 0..keys {
        let key = text_of(r)?;
        let kind = u32_of(r)?;
        values.insert(key, value_of(r, kind)?);
    }
    Ok(Header { version, values })
}

fn bytes<const N: usize>(r: &mut impl Read) -> Result<[u8; N]> {
    let mut b = [0u8; N];
    r.read_exact(&mut b).context("the header ends early")?;
    Ok(b)
}

fn u32_of(r: &mut impl Read) -> Result<u32> {
    Ok(u32::from_le_bytes(bytes(r)?))
}

fn u64_of(r: &mut impl Read) -> Result<u64> {
    Ok(u64::from_le_bytes(bytes(r)?))
}

fn text_of(r: &mut impl Read) -> Result<String> {
    let len = u64_of(r)?;
    if len > LONGEST_TEXT {
        bail!("a text in the header claims {len} bytes");
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf).context("the header ends early")?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Bytes taken by one value of a fixed-size kind; `None` for text and lists.
fn fixed_size(kind: u32) -> Result<Option<i64>> {
    Ok(Some(match kind {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4 | 5 | 6 => 4,
        10..=12 => 8,
        8 | 9 => return Ok(None),
        other => bail!("the header has a value of unknown kind {other}"),
    }))
}

fn value_of(r: &mut BufReader<File>, kind: u32) -> Result<Value> {
    Ok(match kind {
        0 => Value::Int(i64::from(u8::from_le_bytes(bytes(r)?))),
        1 => Value::Int(i64::from(i8::from_le_bytes(bytes(r)?))),
        2 => Value::Int(i64::from(u16::from_le_bytes(bytes(r)?))),
        3 => Value::Int(i64::from(i16::from_le_bytes(bytes(r)?))),
        4 => Value::Int(i64::from(u32::from_le_bytes(bytes(r)?))),
        5 => Value::Int(i64::from(i32::from_le_bytes(bytes(r)?))),
        6 => Value::Float(f64::from(f32::from_le_bytes(bytes(r)?))),
        7 => Value::Bool(u8::from_le_bytes(bytes(r)?) != 0),
        8 => Value::Text(text_of(r)?),
        9 => {
            let inner = u32_of(r)?;
            let count = u64_of(r)?;
            skip_list(r, inner, count, 1)?;
            Value::List(count)
        }
        10 => Value::Int(i64::try_from(u64_of(r)?).unwrap_or(i64::MAX)),
        11 => Value::Int(i64::from_le_bytes(bytes(r)?)),
        12 => Value::Float(f64::from_le_bytes(bytes(r)?)),
        other => bail!("the header has a value of unknown kind {other}"),
    })
}

/// Reads past a list (the token lists hold hundreds of thousands of entries).
fn skip_list(r: &mut BufReader<File>, kind: u32, count: u64, depth: u32) -> Result<()> {
    match fixed_size(kind)? {
        Some(size) => {
            let total = i64::try_from(count).ok().and_then(|c| c.checked_mul(size));
            let total = total.ok_or_else(|| anyhow::anyhow!("a list in the header is too long"))?;
            r.seek_relative(total).context("the header ends early")?;
        }
        None if kind == 8 => {
            for _ in 0..count {
                let len = u64_of(r)?;
                let len = i64::try_from(len).ok().filter(|l| *l as u64 <= LONGEST_TEXT);
                let len = len.ok_or_else(|| anyhow::anyhow!("a text in the header is too long"))?;
                r.seek_relative(len).context("the header ends early")?;
            }
        }
        None => {
            // A list of lists.
            if depth >= DEEPEST_LIST {
                bail!("the header has lists nested more than {DEEPEST_LIST} deep");
            }
            for _ in 0..count {
                let inner = u32_of(r)?;
                let n = u64_of(r)?;
                skip_list(r, inner, n, depth + 1)?;
            }
        }
    }
    Ok(())
}

/// Writes a small GGUF file holding these settings and no tensors, for tests.
#[cfg(test)]
pub(crate) fn write_test_file(path: &Path, values: &[(&str, Value)]) -> std::io::Result<()> {
    fn text(out: &mut Vec<u8>, s: &str) {
        out.extend((s.len() as u64).to_le_bytes());
        out.extend(s.as_bytes());
    }
    let mut out = Vec::new();
    out.extend(MAGIC);
    out.extend(3u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.extend((values.len() as u64).to_le_bytes());
    for (key, value) in values {
        text(&mut out, key);
        match value {
            Value::Int(n) => {
                out.extend(4u32.to_le_bytes());
                out.extend((*n as u32).to_le_bytes());
            }
            Value::Float(f) => {
                out.extend(6u32.to_le_bytes());
                out.extend((*f as f32).to_le_bytes());
            }
            Value::Bool(b) => {
                out.extend(7u32.to_le_bytes());
                out.push(u8::from(*b));
            }
            Value::Text(s) => {
                out.extend(8u32.to_le_bytes());
                text(&mut out, s);
            }
            // A list of that many texts, like a token list.
            Value::List(n) => {
                out.extend(9u32.to_le_bytes());
                out.extend(8u32.to_le_bytes());
                out.extend(n.to_le_bytes());
                for i in 0..*n {
                    text(&mut out, &format!("tok{i}"));
                }
            }
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_is_read_past_its_lists() {
        let dir = crate::test_dir("gguf-read");
        let file = dir.join("m.gguf");
        write_test_file(
            &file,
            &[
                ("general.architecture", Value::Text("llama".into())),
                ("general.name", Value::Text("Tiny Llama".into())),
                ("tokenizer.ggml.tokens", Value::List(5000)),
                ("llama.context_length", Value::Int(8192)),
                ("general.flag", Value::Bool(true)),
            ],
        )
        .unwrap();
        assert!(has_magic(&file));
        let h = read_header(&file).unwrap();
        assert_eq!(h.version, 3);
        assert_eq!(h.architecture(), Some("llama"));
        assert_eq!(h.text("general.name"), Some("Tiny Llama"));
        assert_eq!(h.arch_number("context_length"), Some(8192));
        assert_eq!(h.values.get("tokenizer.ggml.tokens"), Some(&Value::List(5000)));
        assert_eq!(h.values.get("general.flag"), Some(&Value::Bool(true)));
        assert!(!h.is_image_part());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn other_files_are_refused_without_a_panic() {
        let dir = crate::test_dir("gguf-bad");
        let not = dir.join("not.gguf");
        std::fs::write(&not, b"PK\x03\x04 a zip file").unwrap();
        assert!(!has_magic(&not));
        assert!(read_header(&not).is_err());
        let short = dir.join("short.gguf");
        std::fs::write(&short, b"GGUF\x03\x00\x00\x00\x00").unwrap();
        assert!(has_magic(&short));
        assert!(read_header(&short).is_err());
        // A header that claims a text far longer than the file.
        let mut lying = b"GGUF".to_vec();
        lying.extend(3u32.to_le_bytes());
        lying.extend(0u64.to_le_bytes());
        lying.extend(1u64.to_le_bytes());
        lying.extend(u64::MAX.to_le_bytes());
        let long = dir.join("long.gguf");
        std::fs::write(&long, lying).unwrap();
        assert!(read_header(&long).is_err());
        assert!(read_header(&dir.join("missing.gguf")).is_err());

        // Lists inside lists, deeper than any real file: refused, not followed.
        let nested = |depth: usize| {
            let mut out = b"GGUF".to_vec();
            out.extend(3u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
            out.extend(1u64.to_le_bytes());
            out.extend(1u64.to_le_bytes());
            out.push(b'k');
            out.extend(9u32.to_le_bytes());
            for _ in 1..depth {
                out.extend(9u32.to_le_bytes());
                out.extend(1u64.to_le_bytes());
            }
            // The innermost list: no numbers.
            out.extend(4u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
            out
        };
        let shallow = dir.join("shallow.gguf");
        std::fs::write(&shallow, nested(3)).unwrap();
        assert_eq!(read_header(&shallow).unwrap().values.get("k"), Some(&Value::List(1)));
        let deep = dir.join("deep.gguf");
        std::fs::write(&deep, nested(10_000)).unwrap();
        let err = format!("{:#}", read_header(&deep).unwrap_err());
        assert!(err.contains("nested"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
