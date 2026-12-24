//! Changing a configuration file, from `repo_config_set_multivar_in_file`. Only
//! what a branch's upstream needs is here.

use std::ops::Range;

use super::text::parse_with_ranges;

/// Set `branch.<name>.remote` and `merge`, and `rebase` if it is wanted.
///
/// * `data`: the file.
/// * `branch`: the short name of the branch.
/// * `remote`, `merge`: the new values, which replace all old ones.
/// * `rebase`: whether to set `rebase` to true. Otherwise it stays.
///
/// Returns the new contents, or the number of a line that is not valid. The
/// rest of the file stays as it is. New lines go where the old ones were, or
/// into a new section at the end.
pub(crate) fn set_upstream(
    data: &[u8],
    branch: &[u8],
    remote: &[u8],
    merge: &[u8],
    rebase: bool,
) -> Result<Vec<u8>, usize> {
    let prefix = [b"branch.", branch, b"."].concat();
    let is_replaced = |key: &[u8]| match key.strip_prefix(&prefix[..]) {
        Some(b"remote" | b"merge") => true,
        Some(b"rebase") => rebase,
        _ => false,
    };
    let entries = parse_with_ranges(data)?;
    let old: Vec<Range<usize>> = entries
        .into_iter()
        .filter(|((key, _), _)| is_replaced(key))
        .map(|(_, range)| with_indent(data, range))
        .collect();

    let mut lines = [line(b"remote", remote), line(b"merge", merge)].concat();
    if rebase {
        lines.extend(line(b"rebase", b"true"));
    }
    let Some(first) = old.first() else {
        let mut new = data.to_vec();
        if new.last().is_some_and(|&byte| byte != b'\n') {
            new.push(b'\n');
        }
        let name = branch.iter().flat_map(|&byte| match byte {
            b'"' | b'\\' => vec![b'\\', byte],
            _ => vec![byte],
        });
        new.extend(b"[branch \"".iter().copied().chain(name).chain(*b"\"]\n"));
        new.extend(lines);
        return Ok(new);
    };
    let mut new = data[..first.start].to_vec();
    if new.last().is_some_and(|&byte| byte != b'\n') {
        new.push(b'\n');
    }
    new.extend(lines);
    let ends = old.iter().map(|range| range.end);
    let starts = old.iter().skip(1).map(|range| range.start);
    for (end, start) in ends.zip(starts.chain([data.len()])) {
        new.extend(&data[end..start]);
    }
    Ok(new)
}

/// The range of a setting together with the white space before it.
fn with_indent(data: &[u8], range: Range<usize>) -> Range<usize> {
    let before = &data[..range.start];
    let blank = before.iter().rev();
    let blank = blank.take_while(|&&byte| matches!(byte, b' ' | b'\t'));
    range.start - blank.count()..range.end
}

/// `write_pair`
fn line(key: &[u8], value: &[u8]) -> Vec<u8> {
    let needs_quotes = value.first() == Some(&b' ')
        || value.last() == Some(&b' ')
        || value.iter().any(|byte| matches!(byte, b';' | b'#' | b'\r'));
    let quote: &[u8] = if needs_quotes { b"\"" } else { b"" };
    let value: Vec<u8> = value
        .iter()
        .flat_map(|&byte| match byte {
            b'\n' => b"\\n".to_vec(),
            b'\t' => b"\\t".to_vec(),
            b'"' | b'\\' => vec![b'\\', byte],
            _ => vec![byte],
        })
        .collect();
    [b"\t", key, b" = ", quote, &value, quote, b"\n"].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upstream_is_written() {
        let set = |old: &str, rebase| {
            let new = set_upstream(old.as_bytes(), b"a\"b", b"origin", b"refs/heads/m", rebase);
            String::from_utf8(new.unwrap()).unwrap()
        };
        let pairs = "\tremote = origin\n\tmerge = refs/heads/m\n";
        let section = "[branch \"a\\\"b\"]\n";
        assert_eq!(set("", false), format!("{section}{pairs}"));
        assert_eq!(
            set("[core]\n\tbare = false", true),
            format!("[core]\n\tbare = false\n{section}{pairs}\trebase = true\n")
        );
        // Everything else stays, also comments.
        let old = format!(
            "# x\n{section}\tremote = o\n\tmerge = 1 # y\n\tmerge = 2\n\tdescription = d\n; z\n"
        );
        let new = format!("# x\n{section}{pairs}\tdescription = d\n; z\n");
        assert_eq!(set(&old, false), new);
        assert_eq!(set(&new, false), new);
        assert_eq!(
            set("[branch \"a\\\"b\"] remote = o\n[x]\n", false),
            format!("{section}{pairs}[x]\n")
        );
        assert_eq!(set_upstream(b"[a]\n=", b"b", b"o", b"m", false), Err(2));
    }

    #[test]
    fn values_are_quoted_if_needed() {
        assert_eq!(line(b"k", b"a;b"), b"\tk = \"a;b\"\n");
        assert_eq!(line(b"k", b"a\"\\"), b"\tk = a\\\"\\\\\n");
        assert_eq!(line(b"k", b" a"), b"\tk = \" a\"\n");
    }
}
