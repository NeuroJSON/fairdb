//! JSON-Mmap paths (<https://neurojson.org/jsonmmap/draft1>, jdai's `mmap_steps`): `$` for the
//! document, then `.key` or `['key']` for members (a `'` or `\` in a key escaped by `\`; in
//! `.key`, `\.`, `\[` and `\\` for those characters), and `[i]` for array items.

use lounge_jvalue::JValue;

use crate::Error;

/// One step of a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Member(String),
    Item(u64),
}

/// The steps of a path.
pub fn parse(path: &str) -> Result<Vec<Step>, Error> {
    let bad = || Error::Invalid(format!("not a JSON-Mmap path: {path:?}"));
    let b = path.as_bytes();
    if b.first() != Some(&b'$') {
        return Err(bad());
    }
    let mut steps = Vec::new();
    let mut k = 1;
    while k < b.len() {
        match b[k] {
            b'.' => {
                // up to the next unescaped `.` or `[`; `\.`, `\[` and `\\` stand for the
                // character (as the `_datalinks` view and jsonlab write `$.a\.nii\.gz`)
                let mut key = String::new();
                let mut i = k + 1;
                while i < b.len() && b[i] != b'.' && b[i] != b'[' {
                    if b[i] == b'\\' && matches!(b.get(i + 1), Some(b'.' | b'[' | b'\\')) {
                        key.push(b[i + 1] as char);
                        i += 2;
                        continue;
                    }
                    let c = path[i..].chars().next().ok_or_else(bad)?;
                    key.push(c);
                    i += c.len_utf8();
                }
                if i == k + 1 {
                    return Err(bad());
                }
                steps.push(Step::Member(key));
                k = i;
            }
            b'[' if b.get(k + 1) == Some(&b'\'') => {
                let mut key = String::new();
                let mut i = k + 2;
                let mut chars = path[i..].char_indices();
                loop {
                    let Some((off, c)) = chars.next() else {
                        return Err(bad());
                    };
                    match c {
                        '\\' => {
                            let (_, n) = chars.next().ok_or_else(bad)?;
                            key.push(n);
                        }
                        '\'' => {
                            i += off + 1;
                            break;
                        }
                        c => key.push(c),
                    }
                }
                if b.get(i) != Some(&b']') {
                    return Err(bad());
                }
                steps.push(Step::Member(key));
                k = i + 1;
            }
            b'[' => {
                let end = path[k..].find(']').map(|e| k + e).ok_or_else(bad)?;
                let n: u64 = path[k + 1..end].parse().map_err(|_| bad())?;
                steps.push(Step::Item(n));
                k = end + 1;
            }
            _ => return Err(bad()),
        }
    }
    Ok(steps)
}

/// The value at a path, if there is one.
pub fn lookup<'a>(v: &'a JValue, steps: &[Step]) -> Option<&'a JValue> {
    let mut cur = v;
    for s in steps {
        cur = match (s, cur) {
            (Step::Member(k), JValue::Object(o)) => o.get(k.as_str())?,
            (Step::Item(i), JValue::Array(a)) => a.get(*i as usize)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// A mutable reference to the value at a path.
pub fn lookup_mut<'a>(v: &'a mut JValue, steps: &[Step]) -> Option<&'a mut JValue> {
    let mut cur = v;
    for s in steps {
        cur = match (s, cur) {
            (Step::Member(k), JValue::Object(o)) => o.get_mut(k.as_str())?,
            (Step::Item(i), JValue::Array(a)) => a.get_mut(*i as usize)?,
            _ => return None,
        };
    }
    Some(cur)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        use Step::*;
        assert_eq!(parse("$").unwrap(), []);
        assert_eq!(
            parse("$.a.b[2]['c.d'][10]").unwrap(),
            [
                Member("a".into()),
                Member("b".into()),
                Item(2),
                Member("c.d".into()),
                Item(10)
            ]
        );
        assert_eq!(parse(r"$['it\'s']").unwrap(), [Member("it's".into())]);
        // escapes in the dotted form, as the _datalinks view writes paths; other backslashes
        // stay as they are; keys that are not ASCII
        assert_eq!(
            parse(r"$.sub-01.anat.sub-01_T1w\.nii\.gz").unwrap(),
            [
                Member("sub-01".into()),
                Member("anat".into()),
                Member("sub-01_T1w.nii.gz".into())
            ]
        );
        assert_eq!(parse(r"$.a\[0]").unwrap(), [Member("a[0]".into())]);
        assert_eq!(parse(r"$.a\\.b").unwrap(), [Member(r"a\".into()), Member("b".into())]);
        assert_eq!(parse(r"$.a\b").unwrap(), [Member(r"a\b".into())]);
        assert_eq!(parse("$.café.x").unwrap(), [Member("café".into()), Member("x".into())]);
        for bad in ["", "a", "$.", "$[x]", "$['a'", "$['a'x", "$[1", "$x"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        let v: JValue = serde_json::from_str::<serde_json::Value>(r#"{"a":{"b":[0,1,{"c.d":"x"}]}}"#)
            .unwrap()
            .into();
        assert_eq!(
            lookup(&v, &parse("$.a.b[2]['c.d']").unwrap()),
            Some(&JValue::Str("x".into()))
        );
        assert_eq!(lookup(&v, &parse("$.a.z").unwrap()), None);
        assert_eq!(lookup(&v, &parse("$.a[0]").unwrap()), None);
    }
}
