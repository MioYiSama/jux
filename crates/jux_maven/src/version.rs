use crate::MavenError;
use std::{cmp::Ordering, fmt, str::FromStr};

// Maven's nested item ordering follows Apache Maven ComparableVersion (Apache-2.0).
#[derive(Debug, Clone, Eq, PartialEq)]
enum Item {
    Num(String),
    Qual(String),
    Combo(String, String),
    List(Vec<Item>),
}
fn qualifier(s: &str) -> (i32, &str) {
    match s {
        "alpha" => (-5, ""),
        "beta" => (-4, ""),
        "milestone" => (-3, ""),
        "rc" | "cr" => (-2, ""),
        "snapshot" => (-1, ""),
        "" | "ga" | "final" | "release" => (0, ""),
        "sp" => (1, ""),
        _ => (2, s),
    }
}
fn number(s: &str) -> String {
    let n = s.trim_start_matches('0');
    if n.is_empty() { "0".into() } else { n.into() }
}
fn item(s: &str, digit: bool, combo: bool) -> Item {
    if combo {
        let s = s.replace('-', "");
        let pos = s.find(|c: char| c.is_ascii_digit()).unwrap_or(s.len());
        let q = match &s[..pos] {
            "a" => "alpha",
            "b" => "beta",
            "m" => "milestone",
            other => other,
        };
        Item::Combo(q.into(), number(&s[pos..]))
    } else if digit {
        Item::Num(number(s))
    } else {
        Item::Qual(s.into())
    }
}
fn null(item: &Item) -> bool {
    match item {
        Item::Num(n) => n == "0",
        Item::Qual(q) => q.is_empty(),
        Item::List(v) => v.is_empty(),
        Item::Combo(_, _) => false,
    }
}
fn normalize(v: &mut Vec<Item>) {
    let mut i = v.len();
    while i > 0 {
        i -= 1;
        if null(&v[i]) {
            let remove = i + 1 == v.len()
                || matches!(v.get(i + 1), Some(Item::Qual(_)))
                || matches!(v.get(i+1),Some(Item::List(items)) if matches!(items.first(),Some(Item::Qual(_) | Item::Combo(_,_))));
            if remove {
                v.remove(i);
            }
        }
    }
    if v.len() == 1
        && matches!(v.first(), Some(Item::List(_)))
        && let Item::List(inner) = v.remove(0)
    {
        *v = inner;
    }
}
fn tokenize(s: &str) -> Vec<Item> {
    let s = s.to_lowercase();
    let mut stack: Vec<Vec<Item>> = vec![Vec::new()];
    let mut start = 0;
    let mut digit = false;
    let mut combo = false;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '.' || c == '-' {
            if c == '-'
                && i > start
                && !digit
                && chars.peek().is_some_and(|(_, c)| c.is_ascii_digit())
            {
                combo = true;
                continue;
            }
            let value = if i == start {
                Item::Num("0".into())
            } else {
                item(&s[start..i], digit, combo)
            };
            stack
                .last_mut()
                .expect("version parser stack is nonempty")
                .push(value);
            start = i + c.len_utf8();
            if c == '-'
                && !stack
                    .last()
                    .expect("version parser stack is nonempty")
                    .is_empty()
            {
                stack.push(Vec::new());
            }
            combo = false;
        } else if c.is_ascii_digit() {
            if !digit && i > start {
                combo = true;
                if !stack
                    .last()
                    .expect("version parser stack is nonempty")
                    .is_empty()
                {
                    stack.push(Vec::new());
                }
            }
            digit = true;
        } else {
            if digit && i > start {
                stack
                    .last_mut()
                    .expect("version parser stack is nonempty")
                    .push(item(&s[start..i], true, combo));
                start = i;
                stack.push(Vec::new());
                combo = false;
            }
            digit = false;
        }
    }
    if s.len() > start {
        if !digit
            && !stack
                .last()
                .expect("version parser stack is nonempty")
                .is_empty()
        {
            stack.push(Vec::new());
        }
        stack
            .last_mut()
            .expect("version parser stack is nonempty")
            .push(item(&s[start..], digit, combo));
    }
    while stack.len() > 1 {
        let mut child = stack.pop().expect("nested version list exists");
        normalize(&mut child);
        stack
            .last_mut()
            .expect("parent version list exists")
            .push(Item::List(child));
    }
    let mut root = stack.pop().expect("version parser root exists");
    normalize(&mut root);
    root
}
fn cmp_list(a: &[Item], b: &[Item]) -> Ordering {
    for i in 0..a.len().max(b.len()) {
        let order = cmp_item(a.get(i), b.get(i));
        if order != Ordering::Equal {
            return order;
        }
    }
    Ordering::Equal
}
fn cmp_num(a: &str, b: &str) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}
fn cmp_item(a: Option<&Item>, b: Option<&Item>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) | (Some(Item::Qual(_)), Some(Item::Combo(_, _))) => {
            cmp_item(b, a).reverse()
        }
        (Some(Item::Num(a)), None) => cmp_num(a, "0"),
        (Some(Item::Qual(a)), None) => qualifier(a).cmp(&(0, "")),
        (Some(Item::Combo(q, n)), None) => qualifier(q).cmp(&(0, "")).then_with(|| {
            if qualifier(q).0 == 0 {
                cmp_num(n, "0")
            } else {
                Ordering::Equal
            }
        }),
        (Some(Item::List(a)), None) => cmp_list(a, &[]),
        (Some(Item::Num(a)), Some(Item::Num(b))) => cmp_num(a, b),
        (Some(Item::Num(_)), Some(_)) => Ordering::Greater,
        (Some(_), Some(Item::Num(_))) => Ordering::Less,
        (Some(Item::List(a)), Some(Item::List(b))) => cmp_list(a, b),
        (Some(Item::List(a)), Some(b)) => {
            let first = cmp_item(a.first(), Some(b));
            if first == Ordering::Equal {
                cmp_list(a.get(1..).unwrap_or(&[]), &[])
            } else {
                first
            }
        }
        (Some(a), Some(Item::List(b))) => {
            let first = cmp_item(b.first(), Some(a));
            (if first == Ordering::Equal {
                cmp_list(b.get(1..).unwrap_or(&[]), &[])
            } else {
                first
            })
            .reverse()
        }
        (Some(Item::Qual(a)), Some(Item::Qual(b))) => qualifier(a).cmp(&qualifier(b)),
        (Some(Item::Combo(a, an)), Some(Item::Combo(b, bn))) => qualifier(a)
            .cmp(&qualifier(b))
            .then_with(|| cmp_num(an, bn)),
        (Some(Item::Combo(a, n)), Some(Item::Qual(b))) => {
            qualifier(a).cmp(&qualifier(b)).then_with(|| {
                if qualifier(a).0 == 0 {
                    cmp_num(n, "0")
                } else {
                    Ordering::Greater
                }
            })
        }
    }
}
/// A Maven version, ordered by normalized Maven qualifiers and numeric components.
#[derive(Debug, Clone)]
pub struct MavenVersion {
    text: String,
    items: Vec<Item>,
}
impl FromStr for MavenVersion {
    type Err = MavenError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() || s.len() > 256 {
            return Err(MavenError::Invalid(
                "empty or excessively long version".into(),
            ));
        }
        Ok(Self {
            text: s.into(),
            items: tokenize(s),
        })
    }
}
impl fmt::Display for MavenVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}
impl Ord for MavenVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        for i in 0..self.items.len().max(other.items.len()) {
            let c = cmp_item(self.items.get(i), other.items.get(i));
            if c != Ordering::Equal {
                return c;
            }
        }
        Ordering::Equal
    }
}
impl PartialOrd for MavenVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for MavenVersion {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for MavenVersion {}
/// Union of Maven version ranges or a single exact version.
#[derive(Debug, Clone)]
pub struct VersionConstraint {
    ranges: Vec<(Option<MavenVersion>, bool, Option<MavenVersion>, bool)>,
}
impl VersionConstraint {
    /// Returns whether the version satisfies any constituent range.
    pub fn contains(&self, v: &MavenVersion) -> bool {
        self.ranges.iter().any(|(lo, li, hi, ui)| {
            lo.as_ref().is_none_or(|x| v > x || (*li && v == x))
                && hi.as_ref().is_none_or(|x| v < x || (*ui && v == x))
        })
    }
}
impl FromStr for VersionConstraint {
    type Err = MavenError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.is_empty() {
            return Err(MavenError::Invalid("empty version constraint".into()));
        }
        if let Some(rest) = s.strip_prefix('^').or_else(|| s.strip_prefix('~')) {
            let numeric = rest.split_once('-').map_or(rest, |(prefix, _)| prefix);
            let nums: Vec<&str> = numeric.split('.').collect();
            let mut upper: Vec<u64> = nums
                .iter()
                .map(|n| n.parse::<u64>())
                .collect::<Result<_, _>>()
                .map_err(|_| MavenError::Invalid(format!("invalid constraint {s}")))?;
            if upper.is_empty() || nums.iter().any(|n| n.is_empty()) {
                return Err(MavenError::Invalid(format!("invalid constraint {s}")));
            }
            let idx = if s.starts_with('~') {
                usize::from(upper.len() > 1)
            } else {
                upper
                    .iter()
                    .position(|x| *x != 0)
                    .unwrap_or(upper.len() - 1)
            };
            upper[idx] = upper[idx]
                .checked_add(1)
                .ok_or_else(|| MavenError::Invalid(format!("invalid constraint {s}")))?;
            for n in &mut upper[idx + 1..] {
                *n = 0;
            }
            let hi = upper
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(".");
            return Ok(Self {
                ranges: vec![(Some(rest.parse()?), true, Some(hi.parse()?), false)],
            });
        }
        if !s.starts_with('[') && !s.starts_with('(') {
            let v: MavenVersion = s.parse()?;
            return Ok(Self {
                ranges: vec![(Some(v.clone()), true, Some(v), true)],
            });
        }
        let mut ranges = Vec::new();
        let mut remaining = s;
        while !remaining.is_empty() {
            let start = remaining.as_bytes()[0];
            if start != b'[' && start != b'(' {
                return Err(MavenError::Invalid(format!("invalid constraint {s}")));
            }
            let end = remaining
                .find([']', ')'])
                .ok_or_else(|| MavenError::Invalid(format!("invalid constraint {s}")))?;
            let close = remaining.as_bytes()[end];
            let body = &remaining[1..end];
            let (lo, hi) = if let Some((a, b)) = body.split_once(',') {
                (
                    if a.trim().is_empty() {
                        None
                    } else {
                        Some(a.trim().parse()?)
                    },
                    if b.trim().is_empty() {
                        None
                    } else {
                        Some(b.trim().parse()?)
                    },
                )
            } else {
                let v: MavenVersion = body.trim().parse()?;
                if start != b'[' || close != b']' {
                    return Err(MavenError::Invalid(format!("invalid constraint {s}")));
                }
                (Some(v.clone()), Some(v))
            };
            if lo
                .as_ref()
                .zip(hi.as_ref())
                .is_some_and(|(a, b)| a > b || (a == b && (start != b'[' || close != b']')))
            {
                return Err(MavenError::Invalid(format!("empty constraint {s}")));
            }
            ranges.push((lo, start == b'[', hi, close == b']'));
            remaining = remaining[end + 1..].trim_start();
            if remaining.is_empty() {
                break;
            }
            remaining = remaining
                .strip_prefix(',')
                .ok_or_else(|| MavenError::Invalid(format!("invalid constraint {s}")))?
                .trim_start();
            if remaining.is_empty() {
                return Err(MavenError::Invalid(format!("invalid constraint {s}")));
            }
        }
        Ok(Self { ranges })
    }
}
