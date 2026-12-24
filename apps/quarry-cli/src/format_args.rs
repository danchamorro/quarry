//! Format options shared by every command that reads a delimited file, and the
//! `quarry format-profile` command that manages saved ones.

use quarry_core::format_profile::{
    FormatProfile, FormatProfileStore, encoding_id, header_mode_id, parse_delimiter,
    parse_encoding, parse_header_mode,
};
use quarry_core::{Encoding, HeaderMode, OpenOptions};

use super::{CliResult, value};

/// Explicit format options. `None` means the option was not given, which is different from
/// an explicit `auto`: the first falls back to the profile, the second overrides it.
#[derive(Clone, Debug, Default)]
pub(super) struct FormatArgs {
    profile: Option<String>,
    delimiter: Option<Option<u8>>,
    header_mode: Option<HeaderMode>,
    header_offset_rows: Option<usize>,
    encoding: Option<Option<Encoding>>,
}

impl FormatArgs {
    pub(super) fn accepts(option: &str) -> bool {
        matches!(
            option,
            "--format-profile" | "--delimiter" | "--header" | "--header-offset" | "--encoding"
        )
    }

    /// Reads the option at `cursor` and leaves `cursor` on its value.
    pub(super) fn parse(&mut self, args: &[String], cursor: &mut usize) -> CliResult<()> {
        let option = args[*cursor].clone();
        let value = value(args, cursor, &option)?;
        match option.as_str() {
            "--format-profile" => self.profile = Some(value.to_owned()),
            // These messages start with the setting's name, which is also the option's.
            "--delimiter" => self.delimiter = Some(parse_delimiter(value).map_err(flag)?),
            "--header" => self.header_mode = Some(parse_header_mode(value).map_err(flag)?),
            "--encoding" => self.encoding = Some(parse_encoding(value).map_err(flag)?),
            "--header-offset" => {
                self.header_offset_rows = Some(
                    value
                        .parse()
                        .map_err(|_| "--header-offset must be a whole number")?,
                )
            }
            _ => unreachable!("callers check FormatArgs::accepts first"),
        }
        Ok(())
    }

    pub(super) fn header_mode(&self) -> Option<HeaderMode> {
        self.header_mode
    }

    /// Settles each setting: explicit option, then the profile, then automatic detection.
    /// Settings that are valid alone can still conflict, so the result is checked too.
    pub(super) fn resolve(&self) -> CliResult<FormatProfile> {
        let profile = match &self.profile {
            Some(name) => store()?.load(name)?,
            None => FormatProfile::default(),
        };
        let format = self.over(profile);
        format.validate()?;
        Ok(format)
    }

    /// Like [`Self::resolve`], for commands that cannot leave out preamble rows.
    pub(super) fn resolve_without_preamble(&self, command: &str) -> CliResult<FormatProfile> {
        let format = self.resolve()?;
        if format.header_offset_rows > 0 {
            return Err(format!(
                "{command} cannot skip preamble rows. Pass --header-offset 0 to read them as data."
            )
            .into());
        }
        Ok(format)
    }

    fn over(&self, profile: FormatProfile) -> FormatProfile {
        FormatProfile {
            delimiter: self.delimiter.unwrap_or(profile.delimiter),
            header_mode: self.header_mode.unwrap_or(profile.header_mode),
            header_offset_rows: self
                .header_offset_rows
                .unwrap_or(profile.header_offset_rows),
            encoding: self.encoding.unwrap_or(profile.encoding),
        }
    }
}

fn flag(message: String) -> String {
    format!("--{message}")
}

/// Options that reopen an output with the format its source was read with.
pub(super) fn reopen_options(dialect: quarry_core::Dialect) -> OpenOptions {
    OpenOptions {
        delimiter: Some(dialect.delimiter),
        header_mode: if dialect.has_header {
            HeaderMode::FirstRow
        } else {
            HeaderMode::NoHeader
        },
        header_offset_rows: dialect.header_offset_rows,
        ..OpenOptions::default()
    }
}

fn store() -> CliResult<FormatProfileStore> {
    FormatProfileStore::for_current_user()
        .ok_or_else(|| "No home folder to keep format profiles in. Set HOME.".into())
}

const HELP: &str = "Reusable format settings for files from the same source

  quarry format-profile list
  quarry format-profile show NAME
  quarry format-profile save NAME [--delimiter auto|tab|CHAR] [--header auto|first-row|none]
                             [--header-offset N] [--encoding auto|ENCODING] [--replace]
  quarry format-profile delete NAME

Use a profile with --format-profile NAME in any command that reads a delimited file.
An option on the command line takes priority over the profile. Settings missing from both
are detected automatically. Quarry never picks a profile by itself.
The desktop app shows the same profiles in Format. They are small TOML files in";

pub(super) fn format_profile_command(args: Vec<String>) -> CliResult<()> {
    let mut args = args.into_iter();
    let action = args.next();
    let rest: Vec<String> = args.collect();
    let one_name = || match rest.as_slice() {
        [name] => Ok(name.as_str()),
        _ => Err("expected exactly one profile name"),
    };
    match action.as_deref() {
        Some("list") if rest.is_empty() => list(&store()?),
        Some("list") => Err("format-profile list takes no arguments".into()),
        Some("show") => {
            let name = one_name()?;
            print_profile(name, &store()?.load(name)?);
            Ok(())
        }
        Some("save") => save(&store()?, &rest),
        Some("delete") => {
            let name = one_name()?;
            store()?.delete(name)?;
            println!("Deleted format profile \"{name}\".");
            Ok(())
        }
        Some("help" | "--help" | "-h") | None => {
            match store() {
                Ok(store) => println!("{HELP} {}", store.directory().display()),
                Err(_) => println!("{HELP} ~/.config/quarry/formats"),
            }
            Ok(())
        }
        Some(other) => Err(format!(
            "unknown format-profile action {other:?}; run quarry format-profile --help"
        )
        .into()),
    }
}

fn list(store: &FormatProfileStore) -> CliResult<()> {
    let list = store.list()?;
    if list.entries.is_empty() {
        println!("No format profiles in {}", store.directory().display());
    }
    let mut unreadable = 0;
    for entry in &list.entries {
        match &entry.profile {
            Ok(profile) => println!("{}: {}", entry.name, summary(profile)),
            Err(error) => {
                unreadable += 1;
                eprintln!("{}: {error}", entry.name);
            }
        }
    }
    if list.truncated {
        eprintln!("Only the first {} profiles are listed.", list.entries.len());
    }
    match unreadable {
        0 => Ok(()),
        1 => Err("1 format profile cannot be used".into()),
        n => Err(format!("{n} format profiles cannot be used").into()),
    }
}

fn save(store: &FormatProfileStore, args: &[String]) -> CliResult<()> {
    let mut format = FormatArgs::default();
    let mut name = None;
    let mut replace = false;
    let mut cursor = 0;
    while cursor < args.len() {
        match args[cursor].as_str() {
            "--replace" => replace = true,
            option if FormatArgs::accepts(option) => format.parse(args, &mut cursor)?,
            option if option.starts_with('-') => {
                return Err(format!("unknown option {option:?}").into());
            }
            argument if name.is_none() => name = Some(argument.to_owned()),
            argument => return Err(format!("unexpected argument {argument:?}").into()),
        }
        cursor += 1;
    }
    let name = name.ok_or("format-profile save requires a name")?;
    let profile = format.resolve()?;
    if profile == FormatProfile::default() {
        return Err("choose at least one setting other than auto".into());
    }
    let saved = store.save(&name, &profile, replace).map_err(|error| {
        let hint = match error {
            quarry_core::format_profile::FormatProfileError::AlreadyExists(_) => {
                " Add --replace to overwrite it."
            }
            _ => "",
        };
        format!("{error}{hint}")
    })?;
    print_profile(&saved, &profile);
    Ok(())
}

fn print_profile(name: &str, profile: &FormatProfile) {
    println!("{name}: {}", summary(profile));
}

fn summary(profile: &FormatProfile) -> String {
    format!(
        "delimiter {}, header {}, header offset {}, encoding {}",
        match profile.delimiter {
            None => "auto".to_owned(),
            Some(b'\t') => "tab".to_owned(),
            Some(byte) if byte.is_ascii_control() => format!("\\x{byte:02X}"),
            Some(byte) => (byte as char).to_string(),
        },
        header_mode_id(profile.header_mode),
        profile.header_offset_rows,
        profile.encoding.map_or("auto", encoding_id),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: FormatProfile = FormatProfile {
        delimiter: Some(b';'),
        header_mode: HeaderMode::NoHeader,
        header_offset_rows: 3,
        encoding: Some(Encoding::Latin1),
    };

    fn parse(options: &[&str]) -> FormatArgs {
        let args: Vec<String> = options.iter().map(|s| (*s).to_owned()).collect();
        let mut format = FormatArgs::default();
        let mut cursor = 0;
        while cursor < args.len() {
            assert!(FormatArgs::accepts(&args[cursor]));
            format.parse(&args, &mut cursor).unwrap();
            cursor += 1;
        }
        format
    }

    #[test]
    fn explicit_options_win_over_the_profile_one_by_one() {
        assert_eq!(parse(&[]).over(PROFILE), PROFILE);
        for (options, expected) in [
            (
                ["--delimiter", "|"],
                FormatProfile {
                    delimiter: Some(b'|'),
                    ..PROFILE
                },
            ),
            (
                ["--header", "first-row"],
                FormatProfile {
                    header_mode: HeaderMode::FirstRow,
                    ..PROFILE
                },
            ),
            (
                ["--header-offset", "0"],
                FormatProfile {
                    header_offset_rows: 0,
                    ..PROFILE
                },
            ),
            (
                ["--encoding", "utf8"],
                FormatProfile {
                    encoding: Some(Encoding::Utf8),
                    ..PROFILE
                },
            ),
        ] {
            assert_eq!(parse(&options).over(PROFILE), expected, "{options:?}");
        }
    }

    #[test]
    fn an_explicit_auto_turns_a_profile_setting_off() {
        let automatic = parse(&[
            "--delimiter",
            "auto",
            "--header",
            "auto",
            "--header-offset",
            "0",
            "--encoding",
            "auto",
        ]);
        assert_eq!(automatic.over(PROFILE), FormatProfile::default());
    }
}
