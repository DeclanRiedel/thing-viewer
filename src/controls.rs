//! Reader actions are independent of GPUI and document rendering.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fit {
    Width,
    Page,
    Zoom(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub page: u32,
    pub rotation: u8,
    pub dark: bool,
    pub fit: Fit,
}

impl Default for View {
    fn default() -> Self {
        Self {
            page: 0,
            rotation: 0,
            dark: false,
            fit: Fit::Width,
        }
    }
}

impl View {
    pub fn zoom(&mut self, factor: f32, fit_page_scale: f32) {
        let current = match self.fit {
            Fit::Width => 1.,
            Fit::Page => fit_page_scale,
            Fit::Zoom(scale) => scale,
        };
        self.fit = Fit::Zoom((current * factor).clamp(0.25, 4.));
    }
    pub fn turn(&mut self, delta: i32, pages: u32) {
        self.page = (i64::from(self.page) + i64::from(delta))
            .clamp(0, i64::from(pages.saturating_sub(1))) as u32;
    }

    pub fn rotate(&mut self, clockwise: bool) {
        self.rotation = (self.rotation + if clockwise { 1 } else { 3 }) % 4;
    }
}

#[derive(Debug, PartialEq)]
pub enum Command {
    Open(Option<String>),
    Recent,
    Help,
    Quit,
    Dark,
    Rotate(bool),
    Page(u32),
    Fit(Fit),
    Search(String),
    Outline,
    Back,
    Forward,
    Continuous,
    Set(String, String),
    Next(i32),
    Pin(Option<String>),
    Forget(Option<String>),
    ClearHistory,
    Relocate(String, String),
    Highlight,
    Note(String),
    Notes,
}

pub fn parse(input: &str) -> Result<Command, String> {
    let input = input.trim().trim_start_matches(':');
    let (verb, argument) = input.split_once(char::is_whitespace).unwrap_or((input, ""));
    let argument = argument.trim();
    if matches!(verb, "pin" | "forget") {
        let args = shlex::split(argument).ok_or("Unclosed path quote")?;
        if args.len() > 1 {
            return Err("Expected at most one quoted path".into());
        }
        return Ok(if verb == "pin" {
            Command::Pin(args.into_iter().next())
        } else {
            Command::Forget(args.into_iter().next())
        });
    }
    if verb == "relocate" {
        let args = shlex::split(argument).ok_or("Unclosed path quote")?;
        return if args.len() == 2 {
            Ok(Command::Relocate(args[0].clone(), args[1].clone()))
        } else {
            Err("Usage: :relocate <old-path> <new-path> (quote spaces)".into())
        };
    }
    if verb == "note" {
        return Ok(Command::Note(argument.into()));
    }
    if verb == "set" {
        return argument
            .split_once(char::is_whitespace)
            .map(|(k, v)| Command::Set(k.into(), v.trim().into()))
            .ok_or_else(|| "Usage: :set <name> <value>".into());
    }
    if verb == "search" {
        return Ok(Command::Search(argument.into()));
    }
    if matches!(verb, "open" | "o") {
        if argument.is_empty() {
            return Ok(Command::Open(None));
        }
        let path = if let Some(quote) = argument.chars().next().filter(|c| *c == '\'' || *c == '"')
        {
            if argument.len() < 2 || !argument.ends_with(quote) {
                return Err("Unclosed path quote".into());
            }
            &argument[1..argument.len() - 1]
        } else {
            argument
        };
        return if path.is_empty() {
            Err("Enter a file path".into())
        } else {
            Ok(Command::Open(Some(path.into())))
        };
    }
    if !argument.is_empty() {
        return Err(format!("Unexpected argument for :{verb}"));
    }
    match verb {
        "recent" => Ok(Command::Recent),
        "help" => Ok(Command::Help),
        "outline" => Ok(Command::Outline),
        "back" => Ok(Command::Back),
        "forward" => Ok(Command::Forward),
        "continuous-toggle" => Ok(Command::Continuous),
        "next-page" => Ok(Command::Next(1)),
        "previous-page" => Ok(Command::Next(-1)),
        "clear-history" => Ok(Command::ClearHistory),
        "highlight" => Ok(Command::Highlight),
        "notes" => Ok(Command::Notes),
        "q" | "quit" => Ok(Command::Quit),
        "darkmode-toggle" => Ok(Command::Dark),
        "rotate" => Ok(Command::Rotate(true)),
        "rotate-back" => Ok(Command::Rotate(false)),
        "fit-width" => Ok(Command::Fit(Fit::Width)),
        "fit-page" => Ok(Command::Fit(Fit::Page)),
        _ => match verb.parse::<u32>() {
            Ok(page) if page > 0 => Ok(Command::Page(page - 1)),
            _ => Err(format!("Unknown command: :{input} · :help for commands")),
        },
    }
}

pub const COMMANDS: &[&str] = &[
    "open",
    "recent",
    "darkmode-toggle",
    "rotate",
    "rotate-back",
    "fit-width",
    "fit-page",
    "help",
    "quit",
    "search",
    "outline",
    "back",
    "forward",
    "continuous-toggle",
    "set",
    "next-page",
    "previous-page",
    "pin",
    "forget",
    "clear-history",
    "relocate",
    "highlight",
    "note",
    "notes",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_preserve_spaces_and_unicode() {
        assert_eq!(
            parse(":open '~/Documents/één file.pdf'"),
            Ok(Command::Open(Some("~/Documents/één file.pdf".into())))
        );
        assert_eq!(
            parse("o /tmp/a file.pdf"),
            Ok(Command::Open(Some("/tmp/a file.pdf".into())))
        );
        assert!(parse("open \"unfinished").is_err());
        assert!(parse("open ''").is_err());
    }

    #[test]
    fn navigation_cannot_wrap_or_overflow() {
        let mut view = View::default();
        view.turn(-1, 10);
        assert_eq!(view.page, 0);
        view.turn(100, 10);
        assert_eq!(view.page, 9);
        view.turn(1, 0);
        assert_eq!(view.page, 0);
        view.rotate(false);
        assert_eq!(view.rotation, 3);
        view.rotate(true);
        assert_eq!(view.rotation, 0);
    }

    #[test]
    fn page_numbers_and_commands_are_unambiguous() {
        assert_eq!(parse("42"), Ok(Command::Page(41)));
        assert!(parse("0").is_err());
        assert!(parse("4294967296").is_err());
        assert_eq!(parse("darkmode-toggle"), Ok(Command::Dark));
        assert!(parse("recent unexpected").is_err());
    }

    #[test]
    fn zoom_starts_at_the_visible_fit_scale_and_is_reversible() {
        let mut view = View {
            fit: Fit::Page,
            ..View::default()
        };
        view.zoom(1.15, 0.5);
        assert_eq!(view.fit, Fit::Zoom(0.575));
        view.zoom(1. / 1.15, 0.5);
        assert!(matches!(view.fit, Fit::Zoom(scale) if (scale - 0.5).abs() < 0.00001));
        view.zoom(100., 1.);
        assert_eq!(view.fit, Fit::Zoom(4.));
        view.zoom(0.001, 1.);
        assert_eq!(view.fit, Fit::Zoom(0.25));
    }
}
