#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    FieldTooLong(&'static str),
    FieldEmpty(&'static str),
    TooManyTags,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::FieldTooLong(n) => write!(f, "field too long: {n}"),
            Error::FieldEmpty(n) => write!(f, "field empty: {n}"),
            Error::TooManyTags => write!(f, "too many tags"),
        }
    }
}
