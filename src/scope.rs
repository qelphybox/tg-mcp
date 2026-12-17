//! Scopes: the kinds of access a Grant has (ADR-0010). Shared by the OAuth
//! layer (requested at `/authorize`, chosen on Consent, returned by `/token`),
//! the vault (stored with the Grant) and the MCP layer (which tools a caller
//! sees and may call).

use std::fmt;

/// One kind of access. `read` is always granted; `write` is chosen by the
/// user on the Consent screen, and changing it means a new Grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Every tool that only fetches data.
    Read,
    /// Every tool that changes anything in Telegram, in any Chat a tool can name.
    Write,
}

/// Scope names of before ADR-0010. Asked for at `/authorize` they mean
/// `write`; stored with a Grant they make it read-only and [`Scopes::predates_write`].
const LEGACY_WRITE: [&str; 3] = ["draft", "send", "organize"];

impl Scope {
    /// Every Scope, in canonical order: the order of `scopes_supported` and of a
    /// granted `scope` string.
    pub const ALL: [Scope; 2] = [Scope::Read, Scope::Write];

    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Read => "read",
            Scope::Write => "write",
        }
    }

    /// The Scope named exactly `name` (OAuth scope tokens are case-sensitive).
    /// The legacy names are not Scopes: see [`Scopes::parse_request`].
    pub fn parse(name: &str) -> Option<Scope> {
        Scope::ALL.into_iter().find(|scope| scope.as_str() == name)
    }

    fn bit(self) -> u8 {
        1 << (self as u8)
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A set of Scopes that always contains [`Scope::Read`]. Displays as an OAuth
/// `scope` value: space-separated, in canonical order (`read write`).
///
/// A read-only set may also be marked as [predating write](Scopes::predates_write):
/// a Grant stored with `draft`, `send` or `organize`. The mark is not a Scope
/// and is never displayed; it only changes what a refused write says.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Scopes(u8);

/// The mark of a Grant that predates `write`; above every Scope's bit.
const PREDATES_WRITE: u8 = 1 << 7;
/// The mark of a Grant on a server whose operator turned writing off.
const WRITES_OFF: u8 = 1 << 6;

/// Longest `scope` value `/authorize` accepts: every name once, with room for
/// repeats, never a reason to parse kilobytes.
pub const MAX_SCOPE_PARAM_LEN: usize = 256;

/// A requested `scope` value names a Scope this server doesn't have, or is too long.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown scope")]
pub struct UnknownScope;

impl Scopes {
    /// `read` alone: what every Grant has, and all a Grant from before Scopes has.
    pub const READ_ONLY: Scopes = Scopes(1);

    /// `read write`.
    pub const READ_WRITE: Scopes = Scopes(1 | 2);

    /// These Scopes plus `scope`. Adding `write` drops the predating mark.
    pub fn with(self, scope: Scope) -> Scopes {
        let scopes = Scopes(self.0 | scope.bit());
        if scope == Scope::Write {
            Scopes(scopes.0 & !PREDATES_WRITE)
        } else {
            scopes
        }
    }

    pub fn contains(self, scope: Scope) -> bool {
        self.0 & scope.bit() != 0
    }

    /// In canonical order, `read` first.
    pub fn iter(self) -> impl Iterator<Item = Scope> {
        Scope::ALL.into_iter().filter(move |s| self.contains(*s))
    }

    /// Whether `write` is in the set.
    pub fn writes(self) -> bool {
        self.contains(Scope::Write)
    }

    /// Read-only because the Grant was stored with `draft`, `send` or
    /// `organize` before `write` existed: connecting again gets writes back.
    pub fn predates_write(self) -> bool {
        self.0 & PREDATES_WRITE != 0
    }

    /// These Scopes on a server whose operator turned writing off
    /// (`TG_MCP_WRITES=off`): `read` only, marked so a refused write and the
    /// `instructions` say why. The stored Grant keeps its Scopes: with writing
    /// on again, it writes again.
    pub fn writes_turned_off(self) -> Scopes {
        Scopes((self.0 & !Scope::Write.bit()) | WRITES_OFF)
    }

    /// Read-only because the server's operator turned writing off.
    pub fn writes_off(self) -> bool {
        self.0 & WRITES_OFF != 0
    }

    /// An OAuth `scope` request value (space-separated, RFC 6749 §3.3). Missing or
    /// empty means `read`; `read` is added either way. `draft`, `send` and
    /// `organize` ask for `write` (a client may have cached old metadata). An
    /// unknown name fails the whole request.
    pub fn parse_request(value: Option<&str>) -> Result<Scopes, UnknownScope> {
        let value = value.unwrap_or_default();
        if value.len() > MAX_SCOPE_PARAM_LEN {
            return Err(UnknownScope);
        }
        value.split(' ').filter(|name| !name.is_empty()).try_fold(
            Scopes::READ_ONLY,
            |scopes, name| match Scope::parse(name) {
                Some(scope) => Ok(scopes.with(scope)),
                None if LEGACY_WRITE.contains(&name) => Ok(scopes.with(Scope::Write)),
                None => Err(UnknownScope),
            },
        )
    }

    /// The Scopes stored with a Grant. A name this build doesn't know (written by
    /// a newer one) is left out: that only ever takes access away. The legacy
    /// names grant nothing (a Send allow-list of three Chats never becomes
    /// every Chat) and mark the set as predating `write`.
    pub fn from_stored(value: &str) -> Scopes {
        let names = || value.split(' ');
        let scopes: Scopes = names().filter_map(Scope::parse).collect();
        if !scopes.writes() && names().any(|name| LEGACY_WRITE.contains(&name)) {
            Scopes(scopes.0 | PREDATES_WRITE)
        } else {
            scopes
        }
    }
}

impl Default for Scopes {
    fn default() -> Self {
        Scopes::READ_ONLY
    }
}

impl FromIterator<Scope> for Scopes {
    fn from_iter<I: IntoIterator<Item = Scope>>(iter: I) -> Self {
        iter.into_iter().fold(Scopes::READ_ONLY, Scopes::with)
    }
}

impl fmt::Display for Scopes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, scope) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(" ")?;
            }
            f.write_str(scope.as_str())?;
        }
        Ok(())
    }
}

impl fmt::Debug for Scopes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Scopes({self}")?;
        if self.predates_write() {
            f.write_str(", predates write")?;
        }
        if self.writes_off() {
            f.write_str(", writes off")?;
        }
        f.write_str(")")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_is_always_there_and_first() {
        assert_eq!(Scopes::READ_ONLY.to_string(), "read");
        assert_eq!(Scopes::default(), Scopes::READ_ONLY);
        let scopes = Scopes::READ_ONLY.with(Scope::Write);
        assert_eq!(scopes, Scopes::READ_WRITE);
        assert_eq!(scopes.to_string(), "read write");
        assert!(scopes.contains(Scope::Read));
        assert!(scopes.writes());
        assert!(!Scopes::READ_ONLY.writes());
        assert!(!scopes.predates_write());
    }

    #[test]
    fn requests_parse_into_canonical_sets() {
        for (value, expected) in [
            (None, "read"),
            (Some(""), "read"),
            (Some("read"), "read"),
            (Some("write"), "read write"),
            (Some("write read  write"), "read write"),
            // Legacy names, from clients with cached metadata, ask for `write`.
            (Some("draft"), "read write"),
            (Some("read send"), "read write"),
            (Some("organize send draft read"), "read write"),
        ] {
            let scopes = Scopes::parse_request(value).unwrap();
            assert_eq!(scopes.to_string(), expected, "{value:?}");
            assert!(!scopes.predates_write(), "{value:?}");
        }
    }

    #[test]
    fn unknown_or_oversized_requests_fail_whole() {
        for value in [
            "teleport",
            "read teleport",
            "READ",
            "Write",
            "Draft",
            "read\twrite",
            "read,write",
        ] {
            assert_eq!(
                Scopes::parse_request(Some(value)),
                Err(UnknownScope),
                "{value:?}"
            );
        }
        let long = "read ".repeat(MAX_SCOPE_PARAM_LEN / 5 + 1);
        assert_eq!(Scopes::parse_request(Some(&long)), Err(UnknownScope));
    }

    #[test]
    fn stored_values_round_trip_and_unknown_names_take_nothing() {
        for scopes in [Scopes::READ_ONLY, Scopes::READ_WRITE] {
            assert_eq!(Scopes::from_stored(&scopes.to_string()), scopes);
        }
        assert_eq!(Scopes::from_stored("read teleport"), Scopes::READ_ONLY);
        assert_eq!(
            Scopes::from_stored("read write teleport"),
            Scopes::READ_WRITE
        );
        assert_eq!(Scopes::from_stored(""), Scopes::READ_ONLY);
    }

    #[test]
    fn a_grant_stored_with_a_legacy_scope_is_read_only_and_predates_write() {
        for stored in [
            "read draft",
            "read send",
            "read draft send",
            "read organize",
            "read draft send organize",
        ] {
            let scopes = Scopes::from_stored(stored);
            assert!(!scopes.writes(), "{stored}");
            assert!(scopes.predates_write(), "{stored}");
            // What a token response or a refresh says.
            assert_eq!(scopes.to_string(), "read", "{stored}");
        }
        assert!(!Scopes::from_stored("read").predates_write());
        // Never written by us, but `write` wins over a legacy name.
        assert_eq!(Scopes::from_stored("read draft write"), Scopes::READ_WRITE);
    }

    #[test]
    fn writes_turned_off_leaves_read_and_says_why() {
        for scopes in [
            Scopes::READ_WRITE,
            Scopes::READ_ONLY,
            Scopes::from_stored("read draft send"),
        ] {
            let off = scopes.writes_turned_off();
            assert!(!off.writes(), "{scopes:?}");
            assert!(off.writes_off(), "{scopes:?}");
            assert_eq!(off.to_string(), "read");
        }
        assert!(!Scopes::READ_WRITE.writes_off());
    }
}
