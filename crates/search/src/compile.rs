//! A parsed query ([`crate::query::Node`]) as a tantivy query over an index's fields, as
//! Clouseau's and Nouveau's query parsers build Lucene queries:
//! - a term of a text field is analyzed with the field's analyzer (several terms: any of
//!   them); of a string field, matched whole; of a number field, read as a number (Nouveau:
//!   in the request's `locale`) and matched exactly;
//! - a range whose ends are numbers (or `*`) is a range of numbers, else of terms;
//! - prefixes, wildcards, regular expressions and fuzzy terms match the field's terms
//!   (lowercased first when its analyzer lowercases), as Lucene's expanded terms do;
//! - a field no document has indexed matches nothing.

use std::ops::Bound;

use tantivy::query::{
    AllQuery, BooleanQuery, BoostQuery, EmptyQuery, ExistsQuery, Occur as TOccur, PhraseQuery, Query, RangeQuery,
    TermQuery, TermSetQuery,
};
use tantivy::schema::{Field, IndexRecordOption};
use tantivy::{Searcher, Term};

use crate::analyzer::Flavor;
use crate::engine::{enc, Engine, Kind, Meta};
use crate::query::{edits_within, Node, Occur, Wildcard};
use crate::Error;

/// The field a query term without one goes to.
pub const DEFAULT_FIELD: &str = "default";

pub(crate) struct Ctx<'a> {
    pub e: &'a Engine,
    pub meta: &'a Meta,
    pub searcher: &'a Searcher,
    /// Nouveau's `locale`, for numbers.
    pub locale: Option<&'a str>,
}

fn json_term(field: Field, name: &str) -> Term {
    Term::from_field_json_path(field, &enc(name), false)
}

fn str_term(field: Field, name: &str, text: &str) -> Term {
    let mut t = json_term(field, name);
    t.append_type_and_str(text);
    t
}

fn num_term(field: Field, name: &str, v: f64) -> Term {
    let mut t = json_term(field, name);
    t.append_type_and_fast_value(v);
    t
}

/// A number as the query gives it: Java's `Double.parseDouble`, or with a locale as
/// `NumberFormat` reads it (`de`: `.` groups digits and `,` is the decimal point).
pub fn parse_number(s: &str, locale: Option<&str>) -> Option<f64> {
    let s = s.trim();
    let lang = locale
        .map(|l| l.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase())
        .unwrap_or_default();
    // decimal comma, `.` grouping
    const DOT_GROUPS: &[&str] = &[
        "de", "es", "it", "nl", "pt", "id", "tr", "da", "el", "ro", "hr", "sl", "sr", "vi", "is",
    ];
    // decimal comma, space grouping (a `.` ends the number)
    const SPACE_GROUPS: &[&str] = &[
        "fr", "ru", "pl", "cs", "sk", "sv", "fi", "nb", "no", "nn", "uk", "bg", "hu", "lt", "lv", "et",
    ];
    let t: String = if DOT_GROUPS.contains(&lang.as_str()) {
        s.replace('.', "").replace(',', ".")
    } else if SPACE_GROUPS.contains(&lang.as_str()) {
        let cut = s.split('.').next().unwrap_or("");
        cut.replace([' ', '\u{a0}', '\u{202f}'], "").replace(',', ".")
    } else if locale.is_some() {
        s.replace(',', "")
    } else {
        // Java's literal forms: a trailing d/f type, Infinity, NaN
        s.trim_end_matches(['d', 'D', 'f', 'F']).to_string()
    };
    let t = t.trim();
    if t.is_empty()
        || t.chars()
            .any(|c| c.is_ascii_alphabetic() && !"eEinfINFtyYaA".contains(c))
    {
        return None;
    }
    t.parse::<f64>().ok()
}

fn boxed(q: impl Query) -> Box<dyn Query> {
    Box::new(q)
}

impl Ctx<'_> {
    fn kind(&self, name: &str) -> Option<Kind> {
        self.e.kind_of(self.meta, name)
    }

    fn lowercases(&self, name: &str) -> bool {
        // what the analyzer makes of an upper-case word (not "A": a stop word in English)
        self.e.analyzer(name).terms("QZX").first().is_some_and(|t| t == "qzx")
    }

    /// The query; `None` for a clause Lucene drops (a term analyzed to nothing).
    pub fn compile(&self, n: &Node) -> Result<Option<Box<dyn Query>>, Error> {
        Ok(match n {
            Node::All => Some(boxed(AllQuery)),
            Node::Boost(inner, b) => self.compile(inner)?.map(|q| boxed(BoostQuery::new(q, *b))),
            Node::Bool(clauses) => {
                let mut out: Vec<(TOccur, Box<dyn Query>)> = Vec::new();
                for (o, c) in clauses {
                    if let Some(q) = self.compile(c)? {
                        let o = match o {
                            Occur::Must => TOccur::Must,
                            Occur::Should => TOccur::Should,
                            Occur::MustNot => TOccur::MustNot,
                        };
                        out.push((o, q));
                    }
                }
                if out.is_empty() {
                    None
                } else {
                    Some(boxed(BooleanQuery::new(out)))
                }
            }
            Node::Term { field, text } => self.term(name(field), text, false)?,
            Node::Phrase { field, text, slop } => self.phrase(name(field), text, *slop)?,
            Node::Prefix { field, text } => {
                let f = name(field);
                // `field:*`: any value, numbers too
                if text.is_empty() {
                    return Ok(Some(self.exists(f)));
                }
                let p = self.fold(f, text);
                Some(self.expand_where(f, &p, &p, &|_| false, &|_| true))
            }
            Node::Wildcard { field, pattern } => {
                let f = name(field);
                if pattern == "*" {
                    return Ok(Some(self.exists(f)));
                }
                let w = Wildcard::new(&self.fold(f, pattern));
                Some(self.expand_where(f, w.prefix(), w.prefix(), &|_| false, &|t| w.matches(t)))
            }
            Node::Regex { field, pattern } => {
                let f = name(field);
                let re = regex::Regex::new(&format!("^(?:{})$", self.fold(f, pattern)))
                    .map_err(|e| Error::BadRequest(format!("bad regular expression: {e}")))?;
                Some(self.expand(f, &|t| re.is_match(t)))
            }
            Node::Fuzzy { field, text, edits } => {
                let f = name(field);
                let p = self.fold(f, text);
                Some(self.expand(f, &|t| edits_within(&p, t, *edits)))
            }
            Node::Range {
                field,
                lo,
                hi,
                lo_inc,
                hi_inc,
            } => Some(self.range(name(field), lo.as_deref(), hi.as_deref(), *lo_inc, *hi_inc)?),
        })
    }

    /// Lowercased when the field's analyzer lowercases (Lucene's expanded terms).
    fn fold(&self, field: &str, s: &str) -> String {
        if self.kind(field) == Some(Kind::Text) && self.lowercases(field) {
            s.to_lowercase()
        } else {
            s.to_string()
        }
    }

    fn number(&self, s: &str) -> Option<f64> {
        let locale = match self.e.def.flavor {
            Flavor::Nouveau => Some(self.locale.unwrap_or("en")),
            Flavor::Search => None,
        };
        parse_number(s, locale)
    }

    fn num_range(&self, field: &str, lo: Bound<f64>, hi: Bound<f64>) -> Box<dyn Query> {
        let f = self.e.f.n;
        let b = |x: Bound<f64>| match x {
            Bound::Included(v) => Bound::Included(num_term(f, field, v)),
            Bound::Excluded(v) => Bound::Excluded(num_term(f, field, v)),
            Bound::Unbounded => Bound::Unbounded,
        };
        if matches!((&lo, &hi), (Bound::Unbounded, Bound::Unbounded)) {
            return self.exists(field);
        }
        boxed(RangeQuery::new(b(lo), b(hi)))
    }

    fn term(&self, field: &str, text: &str, _quoted: bool) -> Result<Option<Box<dyn Query>>, Error> {
        Ok(match self.kind(field) {
            None => Some(boxed(EmptyQuery)),
            Some(Kind::Num) => Some(match self.number(text) {
                Some(v) => self.num_range(field, Bound::Included(v), Bound::Included(v)),
                None => boxed(EmptyQuery),
            }),
            Some(Kind::Str) => Some(boxed(TermQuery::new(
                str_term(self.e.f.s, field, text),
                IndexRecordOption::Basic,
            ))),
            Some(Kind::Text) => {
                let tf = self.e.text_field(field);
                let terms = self.e.analyzer(field).terms(text);
                let mut qs: Vec<Box<dyn Query>> = terms
                    .iter()
                    .map(|t| boxed(TermQuery::new(str_term(tf, field, t), IndexRecordOption::WithFreqs)))
                    .collect();
                match qs.len() {
                    0 => None,
                    1 => qs.pop(),
                    _ => Some(boxed(BooleanQuery::new(
                        qs.into_iter().map(|q| (TOccur::Should, q)).collect(),
                    ))),
                }
            }
        })
    }

    fn phrase(&self, field: &str, text: &str, slop: u32) -> Result<Option<Box<dyn Query>>, Error> {
        if self.kind(field) != Some(Kind::Text) {
            return self.term(field, text, true);
        }
        let tf = self.e.text_field(field);
        let terms = self.e.analyzer(field).terms_at(text);
        Ok(match terms.len() {
            0 => None,
            1 => Some(boxed(TermQuery::new(
                str_term(tf, field, &terms[0].0),
                IndexRecordOption::WithFreqs,
            ))),
            _ => {
                let first = terms[0].1;
                let list: Vec<(usize, Term)> = terms
                    .iter()
                    .map(|(t, pos, _)| (pos - first, str_term(tf, field, t)))
                    .collect();
                Some(boxed(PhraseQuery::new_with_offset_and_slop(list, slop)))
            }
        })
    }

    /// Documents with any value in the field.
    fn exists(&self, field: &str) -> Box<dyn Query> {
        match self.kind(field) {
            None => boxed(EmptyQuery),
            // (the number column of a JSON field is not found by name: the terms are)
            Some(Kind::Num) => {
                let f = self.e.f.n;
                boxed(RangeQuery::new(
                    Bound::Included(num_term(f, field, f64::NEG_INFINITY)),
                    Bound::Included(num_term(f, field, f64::INFINITY)),
                ))
            }
            Some(Kind::Str) => boxed(ExistsQuery::new(format!("s.{}", enc(field)), false)),
            Some(Kind::Text) => self.expand(field, &|_| true),
        }
    }

    /// The terms of a field that pass a test, any of them.
    fn expand(&self, field: &str, keep: &(dyn Fn(&str) -> bool + Sync)) -> Box<dyn Query> {
        self.expand_where(field, "", "", &|_| false, keep)
    }

    /// The terms of a field from `from` on that start with `within`, up to the first one
    /// `past` stops at, that pass `keep`: any of them. The term dictionary is read from
    /// where they start; a scan of the whole field is split over threads.
    fn expand_where(
        &self,
        field: &str,
        from: &str,
        within: &str,
        past: &(dyn Fn(&str) -> bool + Sync),
        keep: &(dyn Fn(&str) -> bool + Sync),
    ) -> Box<dyn Query> {
        let f = match self.kind(field) {
            None | Some(Kind::Num) => return boxed(EmptyQuery),
            Some(Kind::Str) => self.e.f.s,
            Some(Kind::Text) => self.e.text_field(field),
        };
        let base = str_term(f, field, "").serialized_value_bytes().to_vec();
        let key = |t: &str| [base.as_slice(), t.as_bytes()].concat();
        let need = key(within);
        // slices of the dictionary: [start, end) (no end: to the end of what is needed)
        let slices: Vec<(Vec<u8>, Option<Vec<u8>>)> = if from.is_empty() && within.is_empty() {
            let cuts: Vec<Vec<u8>> = std::iter::once(base.clone())
                .chain(SLICE_CUTS.iter().map(|c| key(c)))
                .collect();
            cuts.iter()
                .enumerate()
                .map(|(i, c)| (c.clone(), cuts.get(i + 1).cloned()))
                .collect()
        } else {
            vec![(key(if from > within { from } else { within }), None)]
        };
        let scan = |ii: &tantivy::InvertedIndexReader, (a, b): &(Vec<u8>, Option<Vec<u8>>)| -> Vec<String> {
            let mut r = ii.terms().range().ge(a);
            if let Some(b) = b {
                r = r.lt(b);
            }
            let Ok(mut s) = r.into_stream() else {
                return Vec::new();
            };
            let mut out = Vec::new();
            while s.advance() {
                let k = s.key();
                if !k.starts_with(&need) {
                    break;
                }
                let Ok(text) = std::str::from_utf8(&k[base.len()..]) else {
                    continue;
                };
                if past(text) {
                    break;
                }
                if keep(text) {
                    out.push(text.to_string());
                }
            }
            out
        };
        let mut found: Vec<String> = Vec::new();
        for seg in self.searcher.segment_readers() {
            let Ok(ii) = seg.inverted_index(f) else { continue };
            if slices.len() == 1 {
                found.extend(scan(&ii, &slices[0]));
                continue;
            }
            let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 8);
            let next = std::sync::atomic::AtomicUsize::new(0);
            let parts: Vec<Vec<String>> = std::thread::scope(|sc| {
                let hs: Vec<_> = (0..threads.min(slices.len()))
                    .map(|_| {
                        sc.spawn(|| {
                            let mut mine = Vec::new();
                            loop {
                                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some(sl) = slices.get(i) else { break };
                                mine.extend(scan(&ii, sl));
                            }
                            mine
                        })
                    })
                    .collect();
                hs.into_iter().map(|h| h.join().unwrap_or_default()).collect()
            });
            found.extend(parts.into_iter().flatten());
        }
        let mut seen = std::collections::HashSet::new();
        let terms: Vec<Term> = found
            .into_iter()
            .filter(|t| seen.insert(t.clone()))
            .map(|t| str_term(f, field, &t))
            .collect();
        if terms.is_empty() {
            return boxed(EmptyQuery);
        }
        boxed(TermSetQuery::new(terms))
    }

    fn range(
        &self,
        field: &str,
        lo: Option<&str>,
        hi: Option<&str>,
        li: bool,
        hi_inc: bool,
    ) -> Result<Box<dyn Query>, Error> {
        let num = |s: Option<&str>| s.map(|x| self.number(x));
        let (ln, hn) = (num(lo), num(hi));
        let numeric = !matches!(ln, Some(None)) && !matches!(hn, Some(None));
        if numeric && (lo.is_some() || hi.is_some()) {
            if self.kind(field) != Some(Kind::Num) {
                return Ok(boxed(EmptyQuery));
            }
            let b = |v: Option<Option<f64>>, inc: bool| match v {
                Some(Some(x)) if inc => Bound::Included(x),
                Some(Some(x)) => Bound::Excluded(x),
                _ => Bound::Unbounded,
            };
            return Ok(self.num_range(field, b(ln, li), b(hn, hi_inc)));
        }
        if lo.is_none() && hi.is_none() {
            return Ok(self.exists(field));
        }
        // a range of terms
        let lo = lo.map(|s| self.fold(field, s));
        let hi = hi.map(|s| self.fold(field, s));
        // from the low end, until past the high one
        let past = |t: &str| match &hi {
            None => false,
            Some(h) if hi_inc => t > h.as_str(),
            Some(h) => t >= h.as_str(),
        };
        let keep = |t: &str| match &lo {
            Some(l) if !li => t > l.as_str(),
            _ => true,
        };
        Ok(self.expand_where(field, lo.as_deref().unwrap_or(""), "", &past, &keep))
    }
}

fn name(f: &Option<String>) -> &str {
    f.as_deref().unwrap_or(DEFAULT_FIELD)
}

/// Where a scan of a whole field's terms is cut, for threads to read the pieces: text terms
/// are mostly lowercase letters and digits.
const SLICE_CUTS: [&str; 19] = [
    "0", "2", "4", "6", "8", "a", "b", "c", "d", "e", "g", "i", "l", "m", "o", "r", "s", "t", "v",
];

#[cfg(test)]
mod tests {
    use super::parse_number;

    #[test]
    fn numbers() {
        assert_eq!(parse_number("10.0", Some("us")), Some(10.0));
        assert_eq!(parse_number("10.0", Some("de")), Some(100.0));
        assert_eq!(parse_number("1,5", Some("de")), Some(1.5));
        assert_eq!(parse_number("Infinity", None), Some(f64::INFINITY));
        assert_eq!(parse_number("1.00", None), Some(1.0));
        assert_eq!(parse_number("apple", None), None);
    }
}
