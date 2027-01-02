// CRM 67 — изменённая версия today CRM, 2027-01-02.
use super::{
    fold,
    search::{letter, mark},
};
use unicode_normalization::UnicodeNormalization;
pub fn key(word: &str) -> String {
    const CYR: [&str; 32] = [
        "a", "b", "v", "g", "d", "e", "zh", "z", "i", "i", "k", "l", "m", "n", "o", "p", "r", "s",
        "t", "u", "f", "h", "ts", "ch", "sh", "sh", "", "i", "", "e", "iu", "ia",
    ];
    let mut latin = String::new();
    for c in fold(word).nfd().filter(|&c| !mark(c)) {
        match c {
            'а'..='я' => latin.push_str(CYR[c as usize - 'а' as usize]),
            'a'..='z' | '0'..='9' => latin.push(c),
            _ => {}
        }
    }
    let s = latin
        .replace("sch", "sh")
        .replace("ch", "%")
        .replace("ph", "f")
        .replace("kh", "h")
        .replace("ck", "k");
    let mut t = String::new();
    for (i, c) in s.char_indices() {
        match c {
            'c' if s[i + 1..].starts_with(['e', 'i', 'y']) => t.push('s'),
            'c' | 'q' => t.push('k'),
            'x' => t.push_str("ks"),
            'w' => t.push('v'),
            _ => t.push(c),
        }
    }
    let mut k = String::new();
    for c in t
        .replace("tz", "ts")
        .replace(['y', 'j'], "i")
        .replace('%', "ch")
        .chars()
    {
        if !k.ends_with(c) {
            k.push(c)
        }
    }
    k
}

pub fn swap(w: &str) -> Option<String> {
    const EN: &str = "qwertyuiop[]asdfghjkl;'zxcvbnm,.`";
    const RU: &str = "йцукенгшщзхъфывапролджэячсмитьбюё";
    for (from, to) in [(EN, RU), (RU, EN)] {
        if w.chars().all(|c| c.is_ascii_digit() || from.contains(c)) && w.chars().any(letter) {
            let s: String = w
                .chars()
                .map(|c| {
                    from.chars()
                        .position(|v| v == c)
                        .and_then(|i| to.chars().nth(i))
                        .unwrap_or(c)
                })
                .collect();
            if s.chars().any(char::is_alphanumeric) {
                return Some(s);
            }
        }
    }
    None
}
pub fn cyrillic(w: &str) -> String {
    if !w.chars().any(|c| ('а'..='я').contains(&c)) {
        return w.into();
    }
    w.chars()
        .map(|c| {
            "acekmoptxybh"
                .find(c)
                .and_then(|i| "асекмортхувн".chars().nth(i))
                .unwrap_or(c)
        })
        .collect()
}
pub fn distance(a: &[u16], b: &[u16], limit: usize) -> usize {
    if a.len().abs_diff(b.len()) > limit {
        return limit + 1;
    }
    let mut old = vec![0; b.len() + 1];
    let mut prev = (0..=b.len()).collect::<Vec<_>>();
    let mut line = old.clone();
    for i in 1..=a.len() {
        line[0] = i;
        let mut best = i;
        for j in 1..=b.len() {
            let mut n = (prev[j] + 1)
                .min(line[j - 1] + 1)
                .min(prev[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                n = n.min(old[j - 2] + 1)
            }
            line[j] = n;
            best = best.min(n);
        }
        if best > limit {
            return limit + 1;
        }
        std::mem::swap(&mut old, &mut prev);
        std::mem::swap(&mut prev, &mut line);
    }
    prev[b.len()]
}
