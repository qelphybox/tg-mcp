//! A bot's Serverless CLI token, `app<id>:<secret>`, as @BotFather's CLI
//! Access gives it. A secret: `Debug` and `Display` never show it, and it is
//! wiped from memory when dropped.

use std::fmt;

use reqwest::header::HeaderValue;
use zeroize::Zeroizing;

use super::ServerlessError;

/// The longest token accepted, in bytes.
pub const MAX_TOKEN_BYTES: usize = 256;

#[derive(Clone)]
pub struct BotToken {
    token: Zeroizing<String>,
    /// Where the public `app<id>` part ends.
    colon: usize,
}

/// Not a token: what is wrong with it, never what it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TokenFormatError {
    #[error("the token is empty")]
    Empty,
    #[error("the token is longer than 256 bytes")]
    TooLong,
    #[error("a CLI Access token looks like app123456:… (it starts with app, digits and a colon)")]
    Shape,
}

impl BotToken {
    /// A token as pasted: surrounding whitespace is dropped; then it must
    /// match `app\d+:\S+` in at most [`MAX_TOKEN_BYTES`] bytes, the secret
    /// part printable ASCII (it goes into an HTTP header).
    pub fn parse(pasted: &str) -> Result<Self, TokenFormatError> {
        let token = pasted.trim();
        if token.is_empty() {
            return Err(TokenFormatError::Empty);
        }
        if token.len() > MAX_TOKEN_BYTES {
            return Err(TokenFormatError::TooLong);
        }
        let (app, secret) = token.split_once(':').ok_or(TokenFormatError::Shape)?;
        let digits = app.strip_prefix("app").ok_or(TokenFormatError::Shape)?;
        let ok = !digits.is_empty()
            && digits.len() <= 20
            && digits.bytes().all(|b| b.is_ascii_digit())
            && !secret.is_empty()
            && secret.bytes().all(|b| b.is_ascii_graphic());
        if !ok {
            return Err(TokenFormatError::Shape);
        }
        Ok(Self {
            colon: app.len(),
            token: Zeroizing::new(token.to_string()),
        })
    }

    /// The public part, `app<id>`: what logs and URLs carry.
    pub fn app_id(&self) -> &str {
        &self.token[..self.colon]
    }

    /// The number in `app<id>`. Taken to be the bot's Telegram id (the
    /// maintainer's reading of his own bot; the CLI doesn't say), so the
    /// acceptance harness checks it against the probe run's `getMe`.
    /// `None` if it doesn't fit an i64.
    pub fn app_number(&self) -> Option<i64> {
        self.app_id()["app".len()..].parse().ok()
    }

    /// The whole token. Only for sealing it, and for Telegram.
    pub fn expose(&self) -> &str {
        &self.token
    }

    /// `Bearer <token>`, marked sensitive so no HTTP layer logs it.
    pub(super) fn bearer(&self) -> Result<HeaderValue, ServerlessError> {
        let value = Zeroizing::new(format!("Bearer {}", self.expose()));
        let mut header = HeaderValue::from_str(&value)
            .map_err(|_| ServerlessError::Unexpected("a token that can't be a header"))?;
        header.set_sensitive(true);
        Ok(header)
    }
}

impl fmt::Debug for BotToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BotToken({}:<redacted>)", self.app_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_cli_access_token() {
        let token = BotToken::parse("  app4242:Zx_9-secret \n").unwrap();
        assert_eq!(token.app_id(), "app4242");
        assert_eq!(token.app_number(), Some(4242));
        let huge = BotToken::parse("app99999999999999999999:x").unwrap();
        assert_eq!(huge.app_number(), None);
        assert_eq!(token.expose(), "app4242:Zx_9-secret");
        assert_eq!(format!("{token:?}"), "BotToken(app4242:<redacted>)");
    }

    #[test]
    fn refuses_what_isnt_one_without_quoting_it() {
        for bad in [
            "",
            "   ",
            "app:secret",
            "appX1:secret",
            "1234:secret",
            "bot123:secret",
            "app12:",
            "app12:sec ret",
            "app12:séc",
            "app12",
        ] {
            let err = BotToken::parse(bad).unwrap_err();
            assert!(!err.to_string().contains("secret"), "{bad}: {err}");
        }
        let long = format!("app1:{}", "a".repeat(MAX_TOKEN_BYTES));
        assert_eq!(
            BotToken::parse(&long).unwrap_err(),
            TokenFormatError::TooLong
        );
        let longest = format!("app1:{}", "a".repeat(MAX_TOKEN_BYTES - 5));
        assert!(BotToken::parse(&longest).is_ok());
    }
}
