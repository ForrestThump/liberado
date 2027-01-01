//! Streaming sentence chunker for pipelined TTS playback.
//!
//! Collects LLM token deltas and yields speakable sentence chunks as soon as a natural boundary
//! completes, so TTS starts speaking the first sentence while the rest of the reply streams in.

const MIN_CHUNK_CHARS: usize = 24;
const MAX_CHUNK_CHARS: usize = 240;

#[derive(Debug, Default)]
pub struct SentenceChunker {
    buf: String,
}

impl SentenceChunker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push a streamed text delta and return any completed speakable chunks.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.buf.push_str(delta);
        let mut ready = Vec::new();
        while let Some(cut) = self.next_cut_index() {
            let chunk = self.buf[..cut].trim().to_string();
            self.buf.drain(..cut);
            let lead = self.buf.len() - self.buf.trim_start().len();
            if lead > 0 {
                self.buf.drain(..lead);
            }
            if !chunk.is_empty() {
                ready.push(chunk);
            }
        }
        ready
    }

    /// Flush any remaining buffered text when the stream finishes.
    pub fn flush(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buf);
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    fn next_cut_index(&self) -> Option<usize> {
        if let Some(pos) = find_sentence_break(&self.buf, MIN_CHUNK_CHARS) {
            return Some(pos);
        }
        if self.buf.len() >= MAX_CHUNK_CHARS {
            return Some(find_word_cut(&self.buf, MAX_CHUNK_CHARS));
        }
        None
    }
}

fn find_sentence_break(s: &str, min_bytes: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        let next = idx + ch.len_utf8();
        if next < min_bytes {
            continue;
        }
        if ch == '\n' && next < s.len() && bytes[next] == b'\n' {
            return Some(next);
        }
        if matches!(ch, '.' | '!' | '?') && next < s.len() && bytes[next].is_ascii_whitespace() {
            if ch == '.' && is_short_abbreviation(&s[..next]) {
                continue;
            }
            return Some(next);
        }
    }
    None
}

fn is_short_abbreviation(prefix: &str) -> bool {
    let last_word = prefix.split_whitespace().next_back().unwrap_or("");
    matches!(
        last_word.to_lowercase().as_str(),
        "dr." | "mr." | "mrs." | "ms." | "vs." | "etc." | "e.g." | "i.e." | "st."
    )
}

fn find_word_cut(s: &str, max_bytes: usize) -> usize {
    let mut cap = max_bytes.min(s.len());
    while cap > 0 && !s.is_char_boundary(cap) {
        cap -= 1;
    }
    if let Some(space) = s[..cap].rfind(char::is_whitespace)
        && space >= MIN_CHUNK_CHARS
    {
        return space;
    }
    cap
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_complete_sentences_and_flushes_remainder() {
        let mut c = SentenceChunker::new();
        assert!(c.push("Hello ").is_empty());
        assert!(c.push("there, Dr. Smith! ").is_empty());
        let first = c.push("How can I help you today? Here is more");
        assert_eq!(
            first,
            vec!["Hello there, Dr. Smith! How can I help you today?"]
        );
        assert_eq!(c.flush().as_deref(), Some("Here is more"));
        assert!(c.flush().is_none());
    }

    #[test]
    fn hard_splits_long_run_on_sentences_on_word_boundary() {
        let mut c = SentenceChunker::new();
        let long = "word ".repeat(60);
        let chunks = c.push(&long);
        assert!(!chunks.is_empty());
        assert!(chunks[0].len() <= MAX_CHUNK_CHARS);
        assert!(c.flush().is_some());
    }
}
