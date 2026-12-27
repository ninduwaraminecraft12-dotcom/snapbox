//! Pure-Rust Myers / LCS unified line-diff generator and glob path matcher (`std` only).

use crate::model::{DiffHunk, DiffLine, DiffStatus, FileDiff};

const MYERS_MAX_D: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

pub fn is_binary_bytes(bytes: &[u8]) -> bool {
    let check_len = bytes.len().min(8192);
    if bytes[..check_len].contains(&0) {
        return true;
    }
    std::str::from_utf8(bytes).is_err()
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.last() == Some(&"") {
        lines.pop();
    }
    for line in &mut lines {
        if let Some(stripped) = line.strip_suffix('\r') {
            *line = stripped;
        }
    }
    lines
}

fn fnv1a_hash(s: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in s.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Computes a unified diff between two optional byte buffers for `path`.
pub fn diff_file_bytes(
    path: &str,
    old_bytes: Option<&[u8]>,
    new_bytes: Option<&[u8]>,
    old_sha256: Option<String>,
    new_sha256: Option<String>,
    context_lines: usize,
) -> FileDiff {
    let status = match (old_bytes.is_some(), new_bytes.is_some()) {
        (false, true) => DiffStatus::Added,
        (true, false) => DiffStatus::Deleted,
        _ => DiffStatus::Modified,
    };

    let old_bin = old_bytes.is_some_and(is_binary_bytes);
    let new_bin = new_bytes.is_some_and(is_binary_bytes);
    if old_bin || new_bin {
        let unified = format!("Binary files a/{path} and b/{path} differ\n");
        return FileDiff {
            path: path.to_string(),
            status,
            old_sha256,
            new_sha256,
            is_binary: true,
            added_lines: 0,
            deleted_lines: 0,
            hunks: Vec::new(),
            unified,
        };
    }

    let old_text = old_bytes
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("");
    let new_text = new_bytes
        .and_then(|b| std::str::from_utf8(b).ok())
        .unwrap_or("");

    diff_text_file(
        path,
        status,
        old_text,
        new_text,
        old_sha256,
        new_sha256,
        context_lines,
    )
}

pub fn diff_text_file(
    path: &str,
    status: DiffStatus,
    old_text: &str,
    new_text: &str,
    old_sha256: Option<String>,
    new_sha256: Option<String>,
    context_lines: usize,
) -> FileDiff {
    let old_lines = split_lines(old_text);
    let new_lines = split_lines(new_text);
    let edits = compute_myers_edits(&old_lines, &new_lines);

    let mut added_lines = 0usize;
    let mut deleted_lines = 0usize;
    for op in &edits {
        match op {
            EditOp::Equal(_, _) => {}
            EditOp::Delete(_) => deleted_lines += 1,
            EditOp::Insert(_) => added_lines += 1,
        }
    }

    let hunks = build_hunks(&old_lines, &new_lines, &edits, context_lines);
    let unified = format_unified_diff(path, status, &hunks);

    FileDiff {
        path: path.to_string(),
        status,
        old_sha256,
        new_sha256,
        is_binary: false,
        added_lines,
        deleted_lines,
        hunks,
        unified,
    }
}

fn compute_myers_edits(old_lines: &[&str], new_lines: &[&str]) -> Vec<EditOp> {
    let n_total = old_lines.len();
    let m_total = new_lines.len();

    let mut prefix = 0usize;
    while prefix < n_total && prefix < m_total && old_lines[prefix] == new_lines[prefix] {
        prefix += 1;
    }

    let mut suffix = 0usize;
    while prefix + suffix < n_total
        && prefix + suffix < m_total
        && old_lines[n_total - 1 - suffix] == new_lines[m_total - 1 - suffix]
    {
        suffix += 1;
    }

    let mut ops = Vec::with_capacity(n_total.max(m_total));
    for i in 0..prefix {
        ops.push(EditOp::Equal(i, i));
    }

    let old_mid = &old_lines[prefix..n_total - suffix];
    let new_mid = &new_lines[prefix..m_total - suffix];

    if old_mid.is_empty() {
        for j in 0..new_mid.len() {
            ops.push(EditOp::Insert(prefix + j));
        }
    } else if new_mid.is_empty() {
        for i in 0..old_mid.len() {
            ops.push(EditOp::Delete(prefix + i));
        }
    } else {
        let mid_ops = myers_middle(old_mid, new_mid, prefix);
        ops.extend(mid_ops);
    }

    for k in 0..suffix {
        ops.push(EditOp::Equal(
            n_total - suffix + k,
            m_total - suffix + k,
        ));
    }

    normalize_edit_order(&mut ops);
    ops
}

fn myers_middle(old_mid: &[&str], new_mid: &[&str], base_offset: usize) -> Vec<EditOp> {
    let n = old_mid.len();
    let m = new_mid.len();
    let max_sum = n + m;
    let limit_d = max_sum.min(MYERS_MAX_D);

    let old_hashes: Vec<u64> = old_mid.iter().map(|s| fnv1a_hash(s)).collect();
    let new_hashes: Vec<u64> = new_mid.iter().map(|s| fnv1a_hash(s)).collect();

    let offset = max_sum;
    let mut v = vec![0usize; 2 * max_sum + 3];
    // compact trace: for step d, stores v[(offset - d - 1)..=(offset + d + 1)] BEFORE step d
    let mut trace: Vec<Vec<usize>> = Vec::new();
    let mut reached_d: Option<usize> = None;

    for d in 0..=limit_d {
        let lo = offset.saturating_sub(d + 1);
        let hi = (offset + d + 1).min(v.len() - 1);
        trace.push(v[lo..=hi].to_vec());

        let d_isize = d as isize;
        let mut k = -d_isize;
        while k <= d_isize {
            let idx = (offset as isize + k) as usize;
            let mut x = if k == -d_isize || (k != d_isize && v[idx - 1] < v[idx + 1]) {
                v[idx + 1]
            } else {
                v[idx - 1] + 1
            };
            let mut y = (x as isize - k) as usize;

            while x < n
                && y < m
                && old_hashes[x] == new_hashes[y]
                && old_mid[x] == new_mid[y]
            {
                x += 1;
                y += 1;
            }

            v[idx] = x;
            if x >= n && y >= m {
                reached_d = Some(d);
                break;
            }
            k += 2;
        }

        if reached_d.is_some() {
            break;
        }
    }

    let Some(final_d) = reached_d else {
        // Fallback for giant completely rewritten files exceeding MYERS_MAX_D
        let mut fallback = Vec::with_capacity(n + m);
        for i in 0..n {
            fallback.push(EditOp::Delete(base_offset + i));
        }
        for j in 0..m {
            fallback.push(EditOp::Insert(base_offset + j));
        }
        return fallback;
    };

    let mut rev_ops = Vec::with_capacity(n + m);
    let mut x = n;
    let mut y = m;

    for d in (1..=final_d).rev() {
        let d_isize = d as isize;
        let k = x as isize - y as isize;
        let lo = offset.saturating_sub(d + 1);
        let snap = &trace[d];
        let get_v = |diag: isize| -> usize {
            let abs_idx = (offset as isize + diag) as usize;
            snap[abs_idx - lo]
        };

        let prev_k = if k == -d_isize || (k != d_isize && get_v(k - 1) < get_v(k + 1)) {
            k + 1
        } else {
            k - 1
        };

        let prev_x = get_v(prev_k);
        let prev_y = (prev_x as isize - prev_k) as usize;

        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            rev_ops.push(EditOp::Equal(base_offset + x, base_offset + y));
        }

        if x == prev_x {
            y -= 1;
            rev_ops.push(EditOp::Insert(base_offset + y));
        } else {
            x -= 1;
            rev_ops.push(EditOp::Delete(base_offset + x));
        }
    }

    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        rev_ops.push(EditOp::Equal(base_offset + x, base_offset + y));
    }

    rev_ops.reverse();
    rev_ops
}

/// Ensures within every contiguous non-Equal edit block, all Deletes precede Inserts.
fn normalize_edit_order(ops: &mut [EditOp]) {
    let mut start = 0usize;
    while start < ops.len() {
        if matches!(ops[start], EditOp::Equal(_, _)) {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < ops.len() && !matches!(ops[end], EditOp::Equal(_, _)) {
            end += 1;
        }
        if end - start > 1 {
            let mut deletes = Vec::new();
            let mut inserts = Vec::new();
            for op in &ops[start..end] {
                match op {
                    EditOp::Delete(_) => deletes.push(*op),
                    EditOp::Insert(_) => inserts.push(*op),
                    EditOp::Equal(_, _) => {}
                }
            }
            let d_len = deletes.len();
            ops[start..start + d_len].copy_from_slice(&deletes);
            ops[start + d_len..end].copy_from_slice(&inserts);
        }
        start = end;
    }
}

fn build_hunks(
    old_lines: &[&str],
    new_lines: &[&str],
    edits: &[EditOp],
    context: usize,
) -> Vec<DiffHunk> {
    let change_indices: Vec<usize> = edits
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| {
            if matches!(op, EditOp::Equal(_, _)) {
                None
            } else {
                Some(idx)
            }
        })
        .collect();

    if change_indices.is_empty() {
        return Vec::new();
    }

    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut cur_first = change_indices[0];
    let mut cur_last = change_indices[0];

    for &idx in &change_indices[1..] {
        if idx <= cur_last + (2 * context) + 1 {
            cur_last = idx;
        } else {
            groups.push((cur_first, cur_last));
            cur_first = idx;
            cur_last = idx;
        }
    }
    groups.push((cur_first, cur_last));

    let mut hunks = Vec::with_capacity(groups.len());

    for (first_change, last_change) in groups {
        let slice_start = first_change.saturating_sub(context);
        let slice_end = (last_change + context + 1).min(edits.len());

        let mut lines = Vec::with_capacity(slice_end - slice_start);
        let mut first_old: Option<usize> = None;
        let mut first_new: Option<usize> = None;
        let mut old_count = 0usize;
        let mut new_count = 0usize;

        for op in &edits[slice_start..slice_end] {
            match *op {
                EditOp::Equal(oi, ni) => {
                    if first_old.is_none() {
                        first_old = Some(oi + 1);
                    }
                    if first_new.is_none() {
                        first_new = Some(ni + 1);
                    }
                    old_count += 1;
                    new_count += 1;
                    lines.push(DiffLine {
                        op: ' ',
                        old_lineno: Some(oi + 1),
                        new_lineno: Some(ni + 1),
                        content: old_lines[oi].to_string(),
                    });
                }
                EditOp::Delete(oi) => {
                    if first_old.is_none() {
                        first_old = Some(oi + 1);
                    }
                    old_count += 1;
                    lines.push(DiffLine {
                        op: '-',
                        old_lineno: Some(oi + 1),
                        new_lineno: None,
                        content: old_lines[oi].to_string(),
                    });
                }
                EditOp::Insert(ni) => {
                    if first_new.is_none() {
                        first_new = Some(ni + 1);
                    }
                    new_count += 1;
                    lines.push(DiffLine {
                        op: '+',
                        old_lineno: None,
                        new_lineno: Some(ni + 1),
                        content: new_lines[ni].to_string(),
                    });
                }
            }
        }

        let old_start = if old_count == 0 {
            0
        } else {
            first_old.unwrap_or(1)
        };
        let new_start = if new_count == 0 {
            0
        } else {
            first_new.unwrap_or(1)
        };

        let header = format!("@@ -{old_start},{old_count} +{new_start},{new_count} @@");
        hunks.push(DiffHunk {
            old_start,
            old_lines: old_count,
            new_start,
            new_lines: new_count,
            header,
            lines,
        });
    }

    hunks
}

fn format_unified_diff(path: &str, status: DiffStatus, hunks: &[DiffHunk]) -> String {
    if hunks.is_empty() {
        return String::new();
    }
    let mut out = String::new();
    match status {
        DiffStatus::Added => {
            out.push_str("--- /dev/null\n");
            out.push_str(&format!("+++ b/{path}\n"));
        }
        DiffStatus::Deleted => {
            out.push_str(&format!("--- a/{path}\n"));
            out.push_str("+++ /dev/null\n");
        }
        DiffStatus::Modified => {
            out.push_str(&format!("--- a/{path}\n"));
            out.push_str(&format!("+++ b/{path}\n"));
        }
    }

    for hunk in hunks {
        out.push_str(&hunk.header);
        out.push('\n');
        for line in &hunk.lines {
            out.push(line.op);
            out.push_str(&line.content);
            out.push('\n');
        }
    }
    out
}

/// Normalizes a relative path to forward slashes (`src/auth.rs`).
pub fn normalize_rel_path(path: &str) -> String {
    let replaced = path.replace('\\', "/");
    let trimmed = replaced.trim().trim_start_matches("./").trim_start_matches('/');
    trimmed.to_string()
}

/// Returns true if `path` matches at least one pattern in `patterns` (or if `patterns` is empty).
/// Supports exact paths (`src/auth.rs`), directory prefixes (`src` or `src/`), and globs (`*.rs`, `src/**/*.rs`).
pub fn matches_any_filter(path: &str, patterns: &[String]) -> bool {
    if patterns.is_empty() {
        return true;
    }
    let norm_path = normalize_rel_path(path);
    patterns
        .iter()
        .any(|pat| matches_single_pattern(&norm_path, pat))
}

pub fn matches_single_pattern(path: &str, raw_pattern: &str) -> bool {
    let pat = normalize_rel_path(raw_pattern);
    if pat.is_empty() || pat == "*" || pat == "**" {
        return true;
    }
    if !pat.contains('*') && !pat.contains('?') {
        if path == pat {
            return true;
        }
        let dir_prefix = if pat.ends_with('/') {
            pat
        } else {
            format!("{pat}/")
        };
        return path.starts_with(&dir_prefix);
    }
    glob_match_bytes(path.as_bytes(), pat.as_bytes())
}

fn glob_match_bytes(path: &[u8], pat: &[u8]) -> bool {
    if pat.is_empty() {
        return path.is_empty();
    }
    if pat.starts_with(b"**/") {
        // Match zero or more leading path segments
        if glob_match_bytes(path, &pat[3..]) {
            return true;
        }
        for (i, &b) in path.iter().enumerate() {
            if b == b'/' && glob_match_bytes(&path[i + 1..], &pat[3..]) {
                return true;
            }
        }
        return false;
    }
    if pat == b"**" {
        return true;
    }
    if pat[0] == b'*' {
        if pat.len() > 1 && pat[1] == b'*' {
            // '**' anywhere else matches any sequence including '/'
            let rest = &pat[2..];
            for i in 0..=path.len() {
                if glob_match_bytes(&path[i..], rest) {
                    return true;
                }
            }
            return false;
        }
        // Single '*' matches anything except '/'
        let rest = &pat[1..];
        for i in 0..=path.len() {
            if i > 0 && path[i - 1] == b'/' {
                break;
            }
            if glob_match_bytes(&path[i..], rest) {
                return true;
            }
        }
        return false;
    }
    if path.is_empty() {
        return false;
    }
    if pat[0] == b'?' {
        return path[0] != b'/' && glob_match_bytes(&path[1..], &pat[1..]);
    }
    path[0] == pat[0] && glob_match_bytes(&path[1..], &pat[1..])
}
