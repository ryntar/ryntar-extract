//! The text as it comes out of a file.

/// Text that ends at a limit.
pub struct Out {
    text: String,
    limit: usize,
    full: bool,
}

impl Out {
    pub fn new(limit: usize) -> Self {
        Out {
            text: String::new(),
            limit,
            full: false,
        }
    }

    pub fn push(&mut self, s: &str) {
        if self.full {
            return;
        }
        let room = self.limit - self.text.len();
        if s.len() <= room {
            return self.text.push_str(s);
        }
        let end = (0..=room).rev().find(|i| s.is_char_boundary(*i)).unwrap_or(0);
        self.text.push_str(&s[..end]);
        self.full = true;
    }

    /// Something was left out before it came here.
    pub fn fill(&mut self) {
        self.full = true;
    }

    pub fn room(&self) -> usize {
        match self.full {
            true => 0,
            false => self.limit - self.text.len(),
        }
    }

    /// Nothing more fits: the rest of the file need not be read.
    pub fn is_full(&self) -> bool {
        self.full
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The text, and whether something was left out.
    pub fn done(self) -> (String, bool) {
        (self.text, self.full)
    }
}

#[cfg(test)]
mod tests {
    use super::Out;

    #[test]
    fn text_ends_at_the_limit_between_characters() {
        let mut o = Out::new(4);
        o.push("aя");
        assert!(!o.is_full());
        o.push("я");
        assert!(o.is_full());
        o.push("b");
        assert_eq!(o.done(), ("aя".to_string(), true));
    }
}
