//! Unified diff hunks, from `git/xdiff/xemit.c` and `git/xdiff/xemit.h`.
//!
//! [`get_hunk`] groups the changes of an edit script into hunks, and
//! [`emit_diff`] writes each hunk's header, context and changed lines.

use crate::ctype::is_space;

use super::utils::{Emit, emit_diffrec, emit_hunk_hdr};
use super::{Change, Env, File};

/// `XDL_EMIT_FUNCNAMES`: put the function name in hunk headers.
pub const FUNCNAMES: u64 = 1 << 0;
/// `XDL_EMIT_NO_HUNK_HDR`: write no hunk headers.
pub const NO_HUNK_HDR: u64 = 1 << 1;
/// `XDL_EMIT_FUNCCONTEXT`: widen each hunk to the whole function
/// (`--function-context`).
pub const FUNCCONTEXT: u64 = 1 << 2;

/// Finds function lines (`find_func_t`): given a line, newline included,
/// and a buffer, write the function name for the line into the buffer and
/// return its length, at most the buffer's, or `None` if the line does
/// not start a function.
///
/// The buffer is 80 bytes for a hunk header and 1 byte when only the
/// answer matters, as in git.
pub type FindFunc<'p> = &'p dyn Fn(&[u8], &mut [u8]) -> Option<usize>;

/// How to write a diff (`xdemitconf_t`).
#[derive(Clone, Copy, Default)]
pub struct EmitConf<'p> {
    /// Lines of context around each change (`ctxlen`, `-U`).
    pub ctxlen: isize,
    /// Unchanged lines between changes that still join them into one hunk,
    /// beyond twice the context (`interhunkctxlen`, `--inter-hunk-context`).
    pub interhunkctxlen: isize,
    /// [`FUNCNAMES`], [`NO_HUNK_HDR`] and [`FUNCCONTEXT`].
    pub flags: u64,
    /// Finds function lines; `None` takes a line that starts with a letter,
    /// `_` or `$`, as git's `def_ff` does.
    pub find_func: Option<FindFunc<'p>>,
}

/// Find the last change of the hunk that starts at `script[start]`, after
/// skipping ignored changes too far from the next change
/// (`xdl_get_hunk`). Returns the first and last change of the hunk, by
/// index, or `None` if only ignored changes are left.
///
/// # Arguments
///
/// * `script`: the changes, first to last.
/// * `start`: where to start.
/// * `conf`: the context lengths.
///
/// # Panics
///
/// If a context length is negative.
pub fn get_hunk(script: &[Change], start: usize, conf: &EmitConf) -> Option<(usize, usize)> {
    assert!(conf.ctxlen >= 0, "negative context length: {}", conf.ctxlen);
    assert!(
        conf.interhunkctxlen >= 0,
        "negative inter-hunk context length: {}",
        conf.interhunkctxlen
    );
    let max_common = conf
        .ctxlen
        .saturating_add(conf.ctxlen)
        .saturating_add(conf.interhunkctxlen);
    let max_ignorable = conf.ctxlen;
    let end = |c: &Change| c.i1 + c.chg1;

    let mut first = start;
    let mut p = start;
    while p < script.len() && script[p].ignore {
        let x = p + 1;
        if x == script.len() || script[x].i1 - end(&script[p]) >= max_ignorable {
            first = x;
        }
        p = x;
    }
    if first == script.len() {
        return None;
    }

    let mut last = first;
    let mut ignored = 0;
    for x in first + 1..script.len() {
        let (prev, ch) = (&script[x - 1], &script[x]);
        let distance = ch.i1 - end(prev);
        if distance > max_common {
            break;
        }
        if distance < max_ignorable && (!ch.ignore || last == x - 1) {
            last = x;
            ignored = 0;
        } else if distance < max_ignorable && ch.ignore {
            ignored += ch.chg2;
        } else if last != x - 1 && ch.i1 + ignored - end(&script[last]) > max_common {
            break;
        } else if !ch.ignore {
            last = x;
            ignored = 0;
        } else {
            ignored += ch.chg2;
        }
    }
    Some((first, last))
}

/// `def_ff`: a line starting with a letter, `_` or `$` is a function line,
/// named by its start, cut to the buffer, without trailing whitespace.
fn def_ff(rec: &[u8], buf: &mut [u8]) -> Option<usize> {
    let first = *rec.first()?;
    if !(first.is_ascii_alphabetic() || first == b'_' || first == b'$') {
        return None;
    }
    let mut len = rec.len().min(buf.len());
    while len > 0 && is_space(rec[len - 1]) {
        len -= 1;
    }
    buf[..len].copy_from_slice(&rec[..len]);
    Some(len)
}

/// `match_func_rec`: whether line `ri` of `xdf` is a function line, with
/// its name in `buf`.
fn match_func_rec(xdf: &File, conf: &EmitConf, ri: isize, buf: &mut [u8]) -> Option<usize> {
    let line = xdf.recs[ri as usize].line;
    match conf.find_func {
        Some(f) => f(line, buf),
        None => def_ff(line, buf),
    }
}

/// `is_func_rec`: whether line `ri` of `xdf` is a function line.
fn is_func_rec(xdf: &File, conf: &EmitConf, ri: isize) -> bool {
    match_func_rec(xdf, conf, ri, &mut [0; 1]).is_some()
}

/// The name of the last function line found (`struct func_line`), which
/// stays for the following hunks until another is found.
struct FuncLine {
    len: usize,
    buf: [u8; 80],
}

/// `get_func_line`: the first function line of the old file from `start`
/// toward `limit`, not including `limit`, or -1; with `func_line`, also
/// its name.
fn get_func_line(
    env: &Env,
    conf: &EmitConf,
    mut func_line: Option<&mut FuncLine>,
    start: isize,
    limit: isize,
) -> isize {
    let step = if start > limit { -1 } else { 1 };
    let nrec = env.file1.nrec() as isize;
    let mut dummy = [0u8; 1];
    let mut l = start;
    while l != limit && 0 <= l && l < nrec {
        let buf: &mut [u8] = match func_line.as_deref_mut() {
            Some(f) => &mut f.buf,
            None => &mut dummy,
        };
        if let Some(len) = match_func_rec(&env.file1, conf, l, buf) {
            if let Some(f) = func_line {
                f.len = len;
            }
            return l;
        }
        l += step;
    }
    -1
}

/// `is_empty_rec`: whether line `ri` of `xdf` is all whitespace.
fn is_empty_rec(xdf: &File, ri: isize) -> bool {
    xdf.recs[ri as usize].line.iter().all(|&c| is_space(c))
}

/// `xdl_emit_record`.
fn emit_record<E: Emit + ?Sized>(
    xdf: &File,
    ri: isize,
    pre: &[u8],
    ecb: &mut E,
) -> Result<(), E::Error> {
    emit_diffrec(xdf.recs[ri as usize].line, pre, ecb)
}

/// Write `script` as unified diff hunks (`xdl_emit_diff`): for each hunk
/// its header, then its lines, prefixed with a space for context, `-` for
/// removed and `+` for added lines.
///
/// # Arguments
///
/// * `env`: the diffed files.
/// * `script`: the changes, from [`build_script`](super::diffi::build_script).
/// * `ecb`: where the output goes.
/// * `conf`: the context and header options.
///
/// # Errors
///
/// The first error from `ecb`.
pub fn emit_diff<E: Emit + ?Sized>(
    env: &Env,
    script: &[Change],
    ecb: &mut E,
    conf: &EmitConf,
) -> Result<(), E::Error> {
    let (nrec1, nrec2) = (env.file1.nrec() as isize, env.file2.nrec() as isize);
    let funccontext = conf.flags & FUNCCONTEXT != 0;
    let mut funclineprev = -1;
    let mut func_line = FuncLine {
        len: 0,
        buf: [0; 80],
    };

    let mut next = 0;
    while next < script.len() {
        let mut xchp = next;
        let Some((mut xch, mut xche)) = get_hunk(script, next, conf) else {
            break;
        };

        // The start of the hunk, with the function before it for
        // FUNCCONTEXT; if that reaches back over ignored changes, they
        // are shown after all and the start found again.
        let (mut s1, mut s2);
        loop {
            s1 = (script[xch].i1 - conf.ctxlen).max(0);
            s2 = (script[xch].i2 - conf.ctxlen).max(0);
            if !funccontext {
                break;
            }
            let mut i1 = script[xch].i1;
            if i1 >= nrec1 {
                // An appended hunk needs no more context if it adds a
                // whole function.
                if (script[xch].i2..nrec2).any(|i2| is_func_rec(&env.file2, conf, i2)) {
                    break;
                }
                i1 = nrec1 - 1;
            }
            let mut fs1 = get_func_line(env, conf, None, i1, -1);
            while fs1 > 0
                && !is_empty_rec(&env.file1, fs1 - 1)
                && !is_func_rec(&env.file1, conf, fs1 - 1)
            {
                fs1 -= 1;
            }
            fs1 = fs1.max(0);
            if fs1 < s1 {
                s2 = (s2 - (s1 - fs1)).max(0);
                s1 = fs1;
                while xchp != xch
                    && script[xchp].i1 + script[xchp].chg1 <= s1
                    && script[xchp].i2 + script[xchp].chg2 <= s2
                {
                    xchp += 1;
                }
                if xchp != xch {
                    xch = xchp;
                    continue;
                }
            }
            break;
        }

        // The end of the hunk, with the rest of the function for
        // FUNCCONTEXT; a change that overlaps it joins the hunk and the end
        // is found again.
        let (mut e1, mut e2);
        loop {
            let last = &script[xche];
            let lctx = conf
                .ctxlen
                .min(nrec1 - (last.i1 + last.chg1))
                .min(nrec2 - (last.i2 + last.chg2));
            e1 = last.i1 + last.chg1 + lctx;
            e2 = last.i2 + last.chg2 + lctx;
            if !funccontext {
                break;
            }
            let mut fe1 = get_func_line(env, conf, None, last.i1 + last.chg1, nrec1);
            while fe1 > 0 && is_empty_rec(&env.file1, fe1 - 1) {
                fe1 -= 1;
            }
            if fe1 < 0 {
                fe1 = nrec1;
            }
            if fe1 > e1 {
                e2 = (e2 + (fe1 - e1)).min(nrec2);
                e1 = fe1;
            }
            if let Some(following) = script.get(xche + 1) {
                let l = following.i1.min(nrec1 - 1);
                if l - conf.ctxlen <= e1 || get_func_line(env, conf, None, l, e1) < 0 {
                    xche += 1;
                    continue;
                }
            }
            break;
        }

        if conf.flags & FUNCNAMES != 0 {
            get_func_line(env, conf, Some(&mut func_line), s1 - 1, funclineprev);
            funclineprev = s1 - 1;
        }
        if conf.flags & NO_HUNK_HDR == 0 {
            emit_hunk_hdr(
                (s1 + 1) as i64,
                (e1 - s1) as i64,
                (s2 + 1) as i64,
                (e2 - s2) as i64,
                &func_line.buf[..func_line.len],
                ecb,
            )?;
        }

        for i2 in s2..script[xch].i2 {
            emit_record(&env.file2, i2, b" ", ecb)?;
        }
        let (mut s1, mut s2) = (script[xch].i1, script[xch].i2);
        for ch in &script[xch..=xche] {
            while s1 < ch.i1 && s2 < ch.i2 {
                emit_record(&env.file2, s2, b" ", ecb)?;
                s1 += 1;
                s2 += 1;
            }
            for i1 in ch.i1..ch.i1 + ch.chg1 {
                emit_record(&env.file1, i1, b"-", ecb)?;
            }
            for i2 in ch.i2..ch.i2 + ch.chg2 {
                emit_record(&env.file2, i2, b"+", ecb)?;
            }
            s1 = ch.i1 + ch.chg1;
            s2 = ch.i2 + ch.chg2;
        }
        let last = &script[xche];
        for i2 in last.i2 + last.chg2..e2 {
            emit_record(&env.file2, i2, b" ", ecb)?;
        }
        next = xche + 1;
    }
    Ok(())
}
