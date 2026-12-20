//! What typed text means: an address, a search, a sum, or a match in a list.

use url::Url;

pub const ENGINES: [(&str, &str); 4] = [
    ("Google", "https://www.google.com/search?q="),
    ("DuckDuckGo", "https://duckduckgo.com/?q="),
    ("Bing", "https://www.bing.com/search?q="),
    ("Ecosia", "https://www.ecosia.org/search?q="),
];

pub fn search_url(text: &str, engine: usize) -> String {
    let query: String = url::form_urlencoded::byte_serialize(text.as_bytes()).collect();
    format!("{}{query}", ENGINES.get(engine).unwrap_or(&ENGINES[0]).1)
}

/// The address `text` stands for, or `None` if it reads like a search.
pub fn as_address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.contains(char::is_whitespace) {
        return None;
    }
    if let Ok(url) = Url::parse(text) {
        match url.scheme() {
            "http" | "https" | "file" | "tern" | "chrome" | "view-source" => return Some(url.to_string()),
            "about" => return Some(text.into()),
            // Pasting one of these is a common way to trick people into running code.
            "javascript" | "data" | "vbscript" => return None,
            _ => {}
        }
    }
    let host_part = text.split(['/', '?', '#']).next().unwrap_or("");
    let host = host_part.rsplit_once(':').map_or(host_part, |(h, port)| if port.parse::<u16>().is_ok() { h } else { host_part });
    let is_ip = host.parse::<std::net::IpAddr>().is_ok();
    let last = host.rsplit('.').next().unwrap_or("");
    let has_ending = host.contains('.') && last.chars().count() >= 2 && last.chars().all(char::is_alphabetic);
    if host == "localhost" || is_ip {
        return Url::parse(&format!("http://{text}")).ok().map(Into::into);
    }
    if has_ending && !host.contains('@') {
        return Url::parse(&format!("https://{text}")).ok().map(Into::into);
    }
    None
}

/// How well `query` matches. Higher is better, `None` is no match.
pub fn score(query: &str, title: &str, url: &str) -> Option<u32> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Some(0);
    }
    let title = title.to_lowercase();
    let url = url.to_lowercase();
    let url = url.split_once("://").map_or(url.as_str(), |(_, rest)| rest);
    let url = url.strip_prefix("www.").unwrap_or(url);
    if url.starts_with(&query) {
        Some(100)
    } else if title.starts_with(&query) {
        Some(90)
    } else if title.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&query)) {
        Some(70)
    } else if title.contains(&query) {
        Some(50)
    } else if url.contains(&query) {
        Some(30)
    } else {
        // Every word somewhere, in any order.
        query.split_whitespace().all(|w| title.contains(w) || url.contains(w)).then_some(20)
    }
}

/// Splits `text` around the first place `query` appears, ignoring case.
pub fn split_match<'a>(text: &'a str, query: &str) -> (&'a str, &'a str, &'a str) {
    let query: Vec<char> = query.trim().chars().flat_map(char::to_lowercase).collect();
    if !query.is_empty() {
        for (start, _) in text.char_indices() {
            let mut left = query.as_slice();
            for (i, c) in text[start..].char_indices() {
                let lower: Vec<char> = c.to_lowercase().collect();
                let Some(rest) = left.strip_prefix(lower.as_slice()) else { break };
                left = rest;
                if left.is_empty() {
                    let end = start + i + c.len_utf8();
                    return (&text[..start], &text[start..end], &text[end..]);
                }
            }
        }
    }
    (text, "", "")
}

/// Works out sums such as `12 * (3 + 4)`. Plain numbers and text give `None`.
pub fn calculate(text: &str) -> Option<String> {
    struct Parser<'a>(std::iter::Peekable<std::str::Chars<'a>>);
    impl Parser<'_> {
        fn eat(&mut self, options: &[char]) -> Option<char> {
            while self.0.next_if(|c| c.is_whitespace()).is_some() {}
            self.0.next_if(|c| options.contains(c))
        }
        fn sum(&mut self, depth: u32) -> Option<f64> {
            let mut value = self.product(depth)?;
            while let Some(op) = self.eat(&['+', '-']) {
                let next = self.product(depth)?;
                value = if op == '+' { value + next } else { value - next };
            }
            Some(value)
        }
        fn product(&mut self, depth: u32) -> Option<f64> {
            let mut value = self.atom(depth)?;
            while let Some(op) = self.eat(&['*', '/', '×', '÷', '%']) {
                let next = self.atom(depth)?;
                value = match op {
                    '*' | '×' => value * next,
                    '%' => value % next,
                    _ => value / next,
                };
            }
            Some(value)
        }
        fn atom(&mut self, depth: u32) -> Option<f64> {
            if depth > 50 {
                return None;
            }
            if self.eat(&['-']).is_some() {
                return self.atom(depth + 1).map(|v| -v);
            }
            if self.eat(&['(']).is_some() {
                let value = self.sum(depth + 1)?;
                return self.eat(&[')']).map(|_| value);
            }
            let mut digits = String::new();
            while let Some(c) = self.0.next_if(|c| c.is_ascii_digit() || *c == '.') {
                digits.push(c);
            }
            digits.parse().ok()
        }
    }
    if !text.contains(['+', '-', '*', '/', '×', '÷', '%']) || !text.contains(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let mut parser = Parser(text.chars().peekable());
    let value = parser.sum(0)?;
    parser.eat(&[]);
    if parser.0.next().is_some() || !value.is_finite() || text.trim().parse::<f64>().is_ok() {
        return None;
    }
    let rounded = format!("{value:.10}");
    Some(rounded.trim_end_matches('0').trim_end_matches('.').to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_addresses_from_searches() {
        let address = |t| as_address(t);
        assert_eq!(address("example.com").as_deref(), Some("https://example.com/"));
        assert_eq!(address(" news.bbc.co.uk/a?b=1 ").as_deref(), Some("https://news.bbc.co.uk/a?b=1"));
        assert_eq!(address("localhost:3000").as_deref(), Some("http://localhost:3000/"));
        assert_eq!(address("127.0.0.1:80/x").as_deref(), Some("http://127.0.0.1/x"));
        assert_eq!(address("http://a.test/").as_deref(), Some("http://a.test/"));
        for search in ["rust slint", "hello", "3.14", "what is example.com", "javascript:alert(1)", "data:text/html,x", "me@example.com", ""] {
            assert_eq!(address(search), None, "{search}");
        }
        assert_eq!(search_url("a b&c", 1), "https://duckduckgo.com/?q=a+b%26c");
    }

    #[test]
    fn ranks_and_splits_matches() {
        assert!(score("git", "GitHub", "https://github.com") > score("hub", "GitHub", "https://github.com"));
        assert_eq!(score("zebra", "GitHub", "https://github.com"), None);
        assert_eq!(split_match("The GitHub page", "github"), ("The ", "GitHub", " page"));
        assert_eq!(split_match("Über İstanbul", "ist"), ("Über İstanbul", "", ""));
        assert_eq!(split_match("مرحبا بك", "بك"), ("مرحبا ", "بك", ""));
    }

    #[test]
    fn does_sums() {
        assert_eq!(calculate("12 * (3 + 4)").as_deref(), Some("84"));
        assert_eq!(calculate("0.1+0.2").as_deref(), Some("0.3"));
        assert_eq!(calculate("-2 - 3").as_deref(), Some("-5"));
        for text in ["1/0", "2024", "-5", "a-b", "1 +", "covid-19", "(1+2"] {
            assert_eq!(calculate(text), None, "{text}");
        }
    }
}
