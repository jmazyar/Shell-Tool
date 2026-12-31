//! Questions that a connection has while it is made, such as for a password.

use std::io;
use std::sync::Arc;

pub struct Field {
    pub label: String,
    /// Shown as dots.
    pub secret: bool,
}

pub struct Question {
    pub title: String,
    pub text: String,
    pub fields: Vec<Field>,
    /// The buttons, besides the one to cancel.
    pub choices: Vec<String>,
    /// Shown as a warning.
    pub warning: bool,
}

pub struct Answer {
    pub values: Vec<String>,
    /// The number of the button.
    pub choice: usize,
}

/// Asks the user, and waits for the answer. There is none when they cancel.
pub type Asker = Arc<dyn Fn(Question) -> Option<Answer> + Send + Sync>;

/// What a connection ends with when the user cancels a question.
pub fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "Cancelled.")
}

/// Asks for one value.
pub fn ask_for(asker: &Asker, title: &str, label: &str, secret: bool) -> io::Result<String> {
    let answer = asker(Question {
        title: title.to_owned(),
        text: String::new(),
        fields: vec![Field {
            label: label.to_owned(),
            secret,
        }],
        choices: vec!["OK".to_owned()],
        warning: false,
    });
    answer
        .and_then(|answer| answer.values.into_iter().next())
        .ok_or_else(cancelled)
}
