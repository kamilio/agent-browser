use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
pub enum OptionValue {
    Bool(bool),
    Number(f64),
    String(String),
    StringList(Vec<String>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Invocation {
    pub command: String,
    pub session: String,
    pub arguments: Vec<String>,
    pub options: BTreeMap<String, OptionValue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OptionKind {
    Bool,
    Number {
        min: Option<i64>,
        max: Option<i64>,
        integer: bool,
    },
    String {
        repeated: bool,
    },
}

#[derive(Clone, Debug)]
struct CommandSpec {
    min_args: usize,
    max_args: usize,
    options: BTreeMap<&'static str, OptionKind>,
}

fn global_option_kind(key: &str) -> Option<OptionKind> {
    match key {
        "json"
        | "raw"
        | "help"
        | "version"
        | "ignore-https-errors"
        | "full-page"
        | "headed"
        | "persistent"
        | "mobile"
        | "with-deps"
        | "dry-run"
        | "force" => Some(OptionKind::Bool),
        "browser" | "channel" | "color-scheme" | "device" | "geolocation" | "load-storage"
        | "lang" | "proxy-server" | "proxy-bypass" | "save-har" | "save-har-glob"
        | "save-storage" | "save-trace" | "timezone" | "user-agent" | "viewport-size"
        | "target" | "output" | "wait-for-selector" | "format" | "profile" => {
            Some(OptionKind::String { repeated: false })
        }
        "wait-for-timeout" | "port" => Some(OptionKind::Number {
            min: Some(0),
            max: Some(3_600_000),
            integer: false,
        }),
        "config" => Some(OptionKind::String { repeated: false }),
        "timeout" => Some(OptionKind::Number {
            min: Some(0),
            max: Some(3_600_000),
            integer: false,
        }),
        _ => None,
    }
}

fn command_spec(name: &str) -> Option<CommandSpec> {
    let mut opts = BTreeMap::new();
    let (min_args, max_args) = match name {
        "install" | "install-deps" | "uninstall" | "show-trace" | "show-report" | "clear-cache"
        | "test" => {
            opts.insert("with-deps", OptionKind::Bool);
            opts.insert("dry-run", OptionKind::Bool);
            opts.insert("force", OptionKind::Bool);
            opts.insert("output", OptionKind::String { repeated: false });
            opts.insert("format", OptionKind::String { repeated: false });
            opts.insert(
                "port",
                OptionKind::Number {
                    min: Some(0),
                    max: Some(65535),
                    integer: true,
                },
            );
            (0, 8)
        }
        "zoom-join" => {
            opts.insert("name", OptionKind::String { repeated: false });
            opts.insert("passcode", OptionKind::String { repeated: false });
            opts.insert(
                "port",
                OptionKind::Number {
                    min: Some(1),
                    max: Some(65535),
                    integer: true,
                },
            );
            opts.insert("live", OptionKind::Bool);
            opts.insert("save-wav", OptionKind::String { repeated: false });
            opts.insert("save-webvtt", OptionKind::String { repeated: false });
            (0, 2)
        }
        "watch"
        | "web-control"
        | "cdp"
        | "cdp-serve"
        | "sessions"
        | "accessibility-snapshot"
        | "click-at"
        | "scroll"
        | "viewport"
        | "resize"
        | "select-option"
        | "video-status"
        | "cookies"
        | "load-cookies"
        | "delete-cookies"
        | "downloads"
        | "save-download"
        | "delete-saved-download" => {
            opts.insert("filename", OptionKind::String { repeated: false });
            opts.insert("format", OptionKind::String { repeated: false });
            opts.insert(
                "port",
                OptionKind::Number {
                    min: Some(1),
                    max: Some(65535),
                    integer: true,
                },
            );
            (0, 4)
        }
        "open" | "cr" | "ff" | "wk" | "codegen" => {
            opts.insert("browser", OptionKind::String { repeated: false });
            opts.insert("headed", OptionKind::Bool);
            opts.insert("persistent", OptionKind::Bool);
            opts.insert("profile", OptionKind::String { repeated: false });
            opts.insert("mobile", OptionKind::Bool);
            opts.insert("device", OptionKind::String { repeated: false });
            opts.insert("target", OptionKind::String { repeated: false });
            opts.insert("output", OptionKind::String { repeated: false });
            opts.insert("color-scheme", OptionKind::String { repeated: false });
            opts.insert("save-har", OptionKind::String { repeated: false });
            (0, 1)
        }
        "goto"
        | "type"
        | "hover"
        | "check"
        | "uncheck"
        | "keydown"
        | "keyup"
        | "cookie-get"
        | "cookie-delete"
        | "state-load"
        | "request"
        | "video-chapter"
        | "generate-locator"
        | "artifact-delete"
        | "state-import-begin"
        | "state-import-commit"
        | "state-transfer-delete" => (1, 1),
        "click" | "dblclick" | "eval" => (1, 2),
        "fill" => {
            opts.insert("submit", OptionKind::Bool);
            (2, 2)
        }
        "fill-secret" | "drag" | "select" | "mousemove" | "state-transfer-read" => (2, 2),
        "drop" => {
            opts.insert("path", OptionKind::String { repeated: true });
            opts.insert("data", OptionKind::String { repeated: true });
            (1, 1)
        }
        "upload" => (1, 64),
        "snapshot" => {
            opts.insert("filename", OptionKind::String { repeated: false });
            opts.insert(
                "depth",
                OptionKind::Number {
                    min: Some(1),
                    max: Some(1_000_000),
                    integer: true,
                },
            );
            opts.insert("boxes", OptionKind::Bool);
            opts.insert("diff", OptionKind::Bool);
            opts.insert(
                "max-bytes",
                OptionKind::Number {
                    min: Some(1),
                    max: Some(1_000_000),
                    integer: true,
                },
            );
            opts.insert("observe", OptionKind::Bool);
            (0, 1)
        }
        "find" => {
            opts.insert("regex", OptionKind::Bool);
            opts.insert(
                "max-results",
                OptionKind::Number {
                    min: Some(1),
                    max: Some(500),
                    integer: true,
                },
            );
            opts.insert(
                "context",
                OptionKind::Number {
                    min: Some(0),
                    max: Some(10),
                    integer: true,
                },
            );
            opts.insert(
                "max-bytes",
                OptionKind::Number {
                    min: Some(1024),
                    max: Some(262_144),
                    integer: true,
                },
            );
            (1, 1)
        }
        "press" => {
            opts.insert("target", OptionKind::String { repeated: false });
            opts.insert("expected-viewport", OptionKind::String { repeated: false });
            opts.insert("expected-document", OptionKind::String { repeated: false });
            (1, 2)
        }
        "route" => {
            opts.insert(
                "status",
                OptionKind::Number {
                    min: Some(100),
                    max: Some(599),
                    integer: true,
                },
            );
            opts.insert("body", OptionKind::String { repeated: false });
            opts.insert("content-type", OptionKind::String { repeated: false });
            (1, 1)
        }
        "wheel" => {
            opts.insert("target", OptionKind::String { repeated: false });
            (2, 3)
        }
        "run-code" | "batch" => {
            opts.insert("filename", OptionKind::String { repeated: false });
            (0, 1)
        }
        "highlight" => {
            opts.insert("style", OptionKind::String { repeated: false });
            opts.insert("hide", OptionKind::Bool);
            (0, 1)
        }
        "help" | "dialog-accept" | "mousedown" | "mouseup" | "tab-new" | "tab-close"
        | "state-save" | "unroute" | "console" | "video-start" | "text" | "html" => (0, 1),
        "close"
        | "go-back"
        | "go-forward"
        | "reload"
        | "tab-list"
        | "cookie-clear"
        | "route-list"
        | "requests"
        | "video-show-actions"
        | "video-hide-actions"
        | "video-stop"
        | "detach"
        | "close-all"
        | "kill-all"
        | "delete-data"
        | "dialog-dismiss"
        | "tracing-start"
        | "tracing-stop"
        | "tracing-status"
        | "artifact-list"
        | "state-export"
        | "cookie-list"
        | "show"
        | "attach"
        | "list"
        | "install-all"
        | "localstorage-list"
        | "localstorage-clear"
        | "sessionstorage-list"
        | "sessionstorage-clear"
        | "tables"
        | "identity"
        | "markdown"
        | "serve-markdown-default"
        | "aria-snapshot"
        | "title"
        | "url" => (0, 0),
        "preview" | "browsh" => {
            opts.insert(
                "cols",
                OptionKind::Number {
                    min: Some(20),
                    max: Some(400),
                    integer: true,
                },
            );
            opts.insert(
                "rows",
                OptionKind::Number {
                    min: Some(6),
                    max: Some(200),
                    integer: true,
                },
            );
            opts.insert("plain", OptionKind::Bool);
            (0, 0)
        }
        "screenshot" | "pdf" | "serve-markdown" | "emulate-media" => (0, 2),
        "har-export" => {
            opts.insert("filename", OptionKind::String { repeated: false });
            (0, 1)
        }
        "set-identity" => (1, 10),
        "localstorage-get"
        | "localstorage-delete"
        | "sessionstorage-get"
        | "sessionstorage-delete"
        | "value"
        | "wait" => (1, 1),
        "localstorage-set" | "sessionstorage-set" | "cookie-set" | "attr" => (2, 2),
        "tab-select" => (1, 1),
        _ => return None,
    };
    Some(CommandSpec {
        min_args,
        max_args,
        options: opts,
    })
}

fn is_negative_number_literal(arg: &str) -> bool {
    let Some(rest) = arg.strip_prefix('-') else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let parts: Vec<&str> = rest.split('.').collect();
    match parts.as_slice() {
        [int_part] => !int_part.is_empty() && int_part.chars().all(|c| c.is_ascii_digit()),
        [int_part, frac_part] => {
            !int_part.is_empty()
                && !frac_part.is_empty()
                && int_part.chars().all(|c| c.is_ascii_digit())
                && frac_part.chars().all(|c| c.is_ascii_digit())
        }
        _ => false,
    }
}

fn is_valid_session_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 64 {
        return false;
    }
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

pub fn parse_invocation(
    argv: &[&str],
    agent_browser_session: Option<&str>,
    playwright_cli_session: Option<&str>,
) -> Result<Invocation, String> {
    let total_chars: usize = argv.iter().map(|a| a.len()).sum();
    if argv.len() > 256 || total_chars > 262_144 {
        return Err("Command arguments too large".to_owned());
    }

    let mut command_name: Option<String> = None;
    let mut explicit_session: Option<String> = None;
    let mut literal = false;
    let mut positional = Vec::new();
    let mut options: BTreeMap<String, OptionValue> = BTreeMap::new();

    let mut index = 0usize;
    while index < argv.len() {
        let argument = argv[index];
        index += 1;
        if !literal && argument == "--" {
            literal = true;
            continue;
        }
        let option_like = !literal
            && argument.starts_with('-')
            && argument != "-"
            && !is_negative_number_literal(argument);
        if !option_like {
            if command_name.is_none() {
                if command_spec(argument).is_none() {
                    return Err(format!("Unknown command: {argument}"));
                }
                command_name = Some(argument.to_owned());
            } else {
                positional.push(argument.to_owned());
            }
            continue;
        }

        let (spelling, mut value) = match argument.split_once('=') {
            Some((s, v)) => (s, Some(v)),
            None => (argument, None),
        };
        let key = if spelling == "-s" || spelling == "--session" {
            "session"
        } else if spelling == "-h" {
            "help"
        } else if spelling == "-V" || spelling == "-v" {
            "version"
        } else if spelling == "-b" {
            "browser"
        } else if spelling == "-o" {
            "output"
        } else {
            spelling.strip_prefix("--").unwrap_or_default()
        };

        let def = if key == "session" {
            Some(OptionKind::String { repeated: false })
        } else if let Some(g) = global_option_kind(key) {
            Some(g)
        } else if let Some(ref cmd) = command_name {
            command_spec(cmd).and_then(|spec| spec.options.get(key).copied())
        } else {
            None
        };

        let Some(kind) = def else {
            return Err(format!("Unknown option: {spelling}"));
        };

        if !matches!(kind, OptionKind::Bool) && value.is_none() {
            let next = argv.get(index).copied();
            let looks_like_flag = next.is_some_and(|n| {
                n == "--"
                    || (n.starts_with('-')
                        && n.trim_start_matches('-')
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_alphabetic()))
            });
            if next.is_none() || looks_like_flag {
                return Err(format!("Missing value for {spelling}"));
            }
            value = next;
            index += 1;
        }

        if key == "session" {
            if explicit_session.is_some() {
                return Err("Session specified twice".to_owned());
            }
            let raw = value.unwrap_or("");
            if raw.is_empty() {
                return Err("--session needs a value".to_owned());
            }
            explicit_session = Some(raw.to_owned());
            continue;
        }

        match kind {
            OptionKind::Bool => {
                let b = match value {
                    None | Some("true") => true,
                    Some("false") => false,
                    _ => return Err(format!("--{key} must be boolean")),
                };
                if options.contains_key(key) {
                    return Err(format!("Option specified twice: --{key}"));
                }
                options.insert(key.to_owned(), OptionValue::Bool(b));
            }
            OptionKind::String { repeated } => {
                let raw = value.unwrap_or("");
                if raw.is_empty() {
                    return Err(format!("--{key} needs a value"));
                }
                if repeated {
                    match options.get_mut(key) {
                        Some(OptionValue::StringList(list)) => list.push(raw.to_owned()),
                        _ => {
                            options.insert(
                                key.to_owned(),
                                OptionValue::StringList(vec![raw.to_owned()]),
                            );
                        }
                    }
                } else {
                    if options.contains_key(key) {
                        return Err(format!("Option specified twice: --{key}"));
                    }
                    options.insert(key.to_owned(), OptionValue::String(raw.to_owned()));
                }
            }
            OptionKind::Number { min, max, integer } => {
                let raw = value.unwrap_or("").trim();
                if raw.is_empty() {
                    return Err(format!("--{key} needs a value"));
                }
                let Ok(num) = raw.parse::<f64>() else {
                    return Err(format!("Invalid number for --{key}"));
                };
                if !num.is_finite()
                    || (integer && num.fract() != 0.0)
                    || min.is_some_and(|m| num < (m as f64))
                    || max.is_some_and(|m| num > (m as f64))
                {
                    return Err(format!("Invalid number for --{key}"));
                }
                if options.contains_key(key) {
                    return Err(format!("Option specified twice: --{key}"));
                }
                options.insert(key.to_owned(), OptionValue::Number(num));
            }
        }
    }

    let session = explicit_session
        .or_else(|| agent_browser_session.map(str::to_owned))
        .or_else(|| playwright_cli_session.map(str::to_owned))
        .unwrap_or_else(|| "default".to_owned());

    if !is_valid_session_name(&session) {
        return Err("Invalid session name".to_owned());
    }

    let cmd = command_name.unwrap_or_else(|| "help".to_owned());
    let spec = command_spec(&cmd).ok_or_else(|| format!("Unknown command: {cmd}"))?;

    let is_help_or_version = matches!(options.get("help"), Some(OptionValue::Bool(true)))
        || matches!(options.get("version"), Some(OptionValue::Bool(true)));

    if !is_help_or_version {
        if positional.len() < spec.min_args || positional.len() > spec.max_args {
            return Err(format!(
                "Invalid argument count for {cmd}: expected {}–{}",
                spec.min_args, spec.max_args
            ));
        }
        if matches!(cmd.as_str(), "run-code" | "batch") {
            let has_pos = !positional.is_empty();
            let has_file = options.contains_key("filename");
            if usize::from(has_pos) + usize::from(has_file) != 1 {
                return Err(format!(
                    "{cmd} needs either an argument or --filename, not both"
                ));
            }
        }
        if cmd == "highlight" && positional.is_empty() && !options.contains_key("hide") {
            return Err("highlight needs a target".to_owned());
        }
        if cmd == "drop" && !options.contains_key("path") && !options.contains_key("data") {
            return Err("drop needs --path or --data".to_owned());
        }
    }

    Ok(Invocation {
        command: cmd,
        session,
        arguments: positional,
        options,
    })
}
