//! Character set detection (charset_normalizer port, see charset_normalizer/ for details).

/// encodings guessed by trafilatura.utils.detect_encoding for non-UTF-8 input
pub fn guesses_trafilatura(bytes: &[u8]) -> Vec<String> {
    crate::charset_normalizer::detect_trafilatura(bytes)
}
