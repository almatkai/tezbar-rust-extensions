//! Prisma CLI Commands: a list to copy commands from, with a short explanation of each. The facts
//! come from the reference of Prisma ORM 7, the words are our own.
use crate::kit::{self, text, After, App, Fault, Page, Row, View};
use serde_json::{json, Value};
use tezbar_extension_sdk::{CoreResult, ExtensionContext};
use tezbar_port_kit::ui;

const REFERENCE: &str = "https://www.prisma.io/docs/orm/v7/reference/prisma-cli-reference";

struct Section {
    title: &'static str,
    icon: &'static str,
    topics: &'static [Topic],
}

struct Topic {
    /// The command without its options, also the heading of the details.
    name: &'static str,
    about: &'static str,
    options: &'static [(&'static str, &'static str)],
    /// The forms in the list: what follows the name, and what it does.
    forms: &'static [(&'static str, &'static str)],
}

const SCHEMA: (&str, &str) = ("--schema", "Path of the schema file, if it is not in the usual place.");
const CONFIG: (&str, &str) = ("--config", "Path of the Prisma config file.");
const URL: (&str, &str) = ("--url", "Database address for this run instead of the one in the Prisma config.");

const SECTIONS: &[Section] = &[
    Section {
        title: "Common",
        icon: "💻",
        topics: &[
            Topic {
                name: "prisma version",
                about: "Shows which versions of Prisma, Node.js and the engines are in use, and the platform. Useful in bug reports.",
                options: &[("--json", "Print the same facts as JSON.")],
                forms: &[("", "Show the installed versions and the platform"), ("--json", "Show the installed versions as JSON")],
            },
            Topic {
                name: "prisma init",
                about: "Prepares the current folder for Prisma: it writes a first schema file, a Prisma config file and an .env file for the database address.",
                options: &[
                    ("--datasource-provider", "Kind of database: postgresql, mysql, sqlite, sqlserver, mongodb, cockroachdb or prisma+postgres."),
                    ("--db", "Also create a Prisma Postgres database. You have to be signed in to the Prisma Console."),
                    ("--prompt", "Describe an app in words; a schema for it is written and deployed to a new Prisma Postgres database."),
                    ("--url", "Database address to write down."),
                    ("--generator-provider", "Generator to use."),
                    ("--output", "Folder for the generated client."),
                    ("--with-model", "Start with a simple User model."),
                ],
                forms: &[("", "Set up Prisma in this folder"), ("--db", "Set up Prisma together with a new Prisma Postgres database"), ("--url [URL]", "Set up Prisma for a database that exists already")],
            },
            Topic {
                name: "prisma generate",
                about: "Runs the generators of the schema, most often to write Prisma Client. Run it again after every change of the schema: in version 7 neither migrate dev nor db push does it for you.",
                options: &[
                    SCHEMA,
                    ("--generator", "Run only this generator. Can be given several times."),
                    ("--watch", "Keep running and generate again whenever the schema changes."),
                    ("--no-hints", "Leave out tips and banners."),
                    ("--allow-no-models", "Generate although the schema has no models."),
                ],
                forms: &[
                    ("", "Run every generator of the schema"),
                    ("--watch", "Generate again whenever the schema changes"),
                    ("--schema=./schema.prisma", "Generate from this schema file"),
                    ("--generator <GENERATOR>", "Run only one of the generators"),
                ],
            },
            Topic {
                name: "prisma validate",
                about: "Checks the schema for mistakes and lists what is wrong. Nothing is changed.",
                options: &[SCHEMA],
                forms: &[("", "Check the schema for mistakes"), ("--schema=./schema.prisma", "Check this schema file for mistakes")],
            },
            Topic {
                name: "prisma format",
                about: "Checks the schema, then rewrites the file with even spacing.",
                options: &[SCHEMA, ("--check", "Change nothing and fail if the file is not formatted. Made for CI.")],
                forms: &[("", "Tidy up the schema file"), ("--schema=./schema.prisma", "Tidy up this schema file")],
            },
        ],
    },
    Section {
        title: "DB",
        icon: "🗄️",
        topics: &[
            Topic {
                name: "prisma db pull",
                about: "Reads the tables of an existing database and writes matching models into the schema file. The database is not changed, but the schema file is, so commit it first.",
                options: &[("--force", "Give up manual changes in the schema and write only what the database has."), ("--print", "Show the result instead of writing the file."), URL, SCHEMA, CONFIG],
                forms: &[
                    ("", "Write models for the tables of a database"),
                    ("--force", "Replace the schema, including manual changes"),
                    ("--print", "Show the resulting schema without writing it"),
                    ("--schema=./schema.prisma", "Write the models into this schema file"),
                ],
            },
            Topic {
                name: "prisma db push",
                about: "Changes the database so that it fits the schema, without a migration file. Good for prototypes; use migrations when the data matters. A missing database is created.",
                options: &[("--force-reset", "Empty the database first. Its data is lost."), ("--accept-data-loss", "Go on although the change will lose data."), URL, SCHEMA, CONFIG],
                forms: &[
                    ("", "Bring the database in line with the schema, without a migration"),
                    ("--force-reset", "Empty the database, then create it anew from the schema"),
                    ("--accept-data-loss", "Push a change that loses data"),
                    ("--schema=./schema.prisma", "Push this schema file"),
                ],
            },
            Topic {
                name: "prisma db seed",
                about: "Runs the seed command from your Prisma config, which fills the database with first data.",
                options: &[("--", "Everything after it is handed to the seed script.")],
                forms: &[("", "Fill the database with the seed script"), ("-- --arg1 value1 --arg2 value2", "Hand own arguments to the seed script")],
            },
            Topic {
                name: "prisma db execute",
                about: "Runs an SQL script against the database. It is not recorded as a migration, and the answers of queries are not shown. It does not work with MongoDB.",
                options: &[("--file", "Script file to run."), ("--stdin", "Read the script from the standard input instead."), CONFIG],
                forms: &[("", "Run an SQL script; needs --file or --stdin")],
            },
        ],
    },
    Section {
        title: "Migrate",
        icon: "☁️",
        topics: &[
            Topic {
                name: "prisma migrate dev",
                about: "For development only. It replays the migrations in a second, temporary database, applies the ones that are missing, and writes a new one if the schema has changed. If the database no longer fits its history, it asks to reset it.",
                options: &[("--name", "Name of the new migration. Without it you are asked."), ("--create-only", "Write the migration but do not apply it, so you can edit it first."), URL, SCHEMA, CONFIG],
                forms: &[
                    ("", "Create and apply a migration while developing"),
                    ("--create-only", "Write a migration without applying it"),
                    ("--name <name>", "Create a migration with this name"),
                    ("--schema=./schema.prisma", "Create a migration from this schema file"),
                ],
            },
            Topic {
                name: "prisma migrate reset",
                about: "For development only. It deletes the database with all its data, creates it again and applies every migration.",
                options: &[("--force", "Do not ask first."), SCHEMA],
                forms: &[
                    ("", "Delete the database and rebuild it from the migrations"),
                    ("--force", "Rebuild the database without asking first"),
                    ("--schema=./schema.prisma", "Rebuild the database for this schema file"),
                ],
            },
            Topic {
                name: "prisma migrate resolve",
                about: "Corrects the migration history of a database, usually in production: after a migration failed, or to start with migrations on a database that exists already. It changes only the record, not the tables. One of the two options is needed.",
                options: &[("--applied", "Record this migration as done."), ("--rolled-back", "Record this migration as undone."), SCHEMA],
                forms: &[
                    ("", "Correct the migration history of a database"),
                    ("--applied <migration>", "Record a migration as done"),
                    ("--rolled-back <migration>", "Record a migration as undone"),
                    ("--schema=./schema.prisma", "Correct the history for this schema file"),
                ],
            },
            Topic {
                name: "prisma migrate status",
                about: "Compares the migration files with the history in the database and says which ones are missing or failed. Nothing is changed.",
                options: &[SCHEMA],
                forms: &[("", "Show which migrations are missing or failed"), ("--schema=./schema.prisma", "Show the state for this schema file")],
            },
            Topic {
                name: "prisma migrate diff",
                about: "Compares two schemas and says what has to change to get from the first to the second. It needs one --from and one --to option.",
                options: &[
                    ("--from-empty, --to-empty", "An empty schema."),
                    ("--from-schema, --to-schema", "The models of a schema file."),
                    ("--from-migrations, --to-migrations", "The result of a folder of migrations."),
                    ("--from-config-datasource, --to-config-datasource", "The database in the Prisma config."),
                    ("--script", "Print SQL instead of a description."),
                    ("--output", "Write to a file."),
                    ("--exit-code", "End with 2 if there is a difference, with 0 if there is none."),
                    CONFIG,
                ],
                forms: &[("--from-<FROM> --to-<TO>", "Compare two schemas")],
            },
        ],
    },
    Section {
        title: "Studio",
        icon: "🪟",
        topics: &[Topic {
            name: "prisma studio",
            about: "Opens a page in the browser where you can look at the rows of the database and edit them. It runs on this computer until you stop it.",
            options: &[("--port", "Port to run on. The usual one is 5555."), ("--browser", "Browser to open; none keeps it closed."), URL, SCHEMA, CONFIG],
            forms: &[
                ("", "Look at the data in the browser and edit it"),
                ("--browser <BROWSER>", "Open Studio in this browser"),
                ("--port <PORT>", "Run Studio on this port"),
                ("--schema=./schema.prisma", "Open Studio for this schema file"),
            ],
        }],
    },
];

fn command(name: &str, form: &str) -> String {
    format!("{name} {form}").trim_end().to_owned()
}

fn topic(name: &str) -> Option<&'static Topic> {
    SECTIONS.iter().flat_map(|section| section.topics).find(|topic| topic.name == name)
}

fn details(topic: &Topic) -> String {
    let options: Vec<String> = topic.options.iter().map(|(flag, about)| format!("- `{}`: {about}", flag.replace(", ", "`, `"))).collect();
    let examples: Vec<String> = topic.forms.iter().map(|(form, about)| format!("# {about}\n{}", command(topic.name, form))).collect();
    format!("# {}\n\n{}\n\n## Options\n\n{}\n\n## Examples\n\n```sh\n{}\n```", topic.name, topic.about, options.join("\n"), examples.join("\n\n"))
}

fn copies(view: &mut View, command: &str) -> Vec<String> {
    let mut ids = vec![kit::copy(view, "Copy to Clipboard", command, "Copied the command")];
    for (title, prefix, key) in [("Copy with NPM Prefix", "npx", "n"), ("Copy with Yarn Prefix", "yarn", "y"), ("Copy with PNPM Prefix", "pnpm dlx", "p")] {
        ids.push(kit::copy(view, title, &format!("{prefix} {command}"), "Copied the command"));
        kit::keys(view, &["opt"], key);
    }
    ids
}

struct Prisma;

impl App for Prisma {
    fn home(&self, _: &Value) -> Value {
        json!({})
    }

    async fn load(&self, _: &ExtensionContext, _: &Value, _: &mut Value) -> Result<(), Fault> {
        Ok(())
    }

    fn draw(&self, screen: &Value, view: &mut View) -> Page {
        if let Some(topic) = topic(text(screen, "topic")) {
            let mut actions = copies(view, text(screen, "command"));
            actions.push(view.action("Open Prisma CLI Reference", "open", REFERENCE));
            return Page::new(topic.name, kit::detail(&details(topic), &[], actions));
        }
        let mut sections = vec![];
        for section in SECTIONS {
            let mut rows = vec![];
            for (topic, (form, about)) in section.topics.iter().flat_map(|topic| topic.forms.iter().map(move |form| (topic, form))) {
                let title = command(topic.name, form);
                let mut actions = copies(view, &title);
                actions.push(view.action("Show Details", "push", json!({"topic": topic.name, "command": title})));
                kit::keys(view, &["opt"], "return");
                rows.push(Row { id: &title, title: &title, subtitle: about, icon: kit::glyph(section.icon), actions, ..Row::default() }.build());
            }
            sections.push(ui::section(section.title, rows));
        }
        Page::new("Prisma CLI Commands", kit::list(sections, json!({"searchBarPlaceholder": "Search commands"})))
    }

    async fn act(&self, _: &ExtensionContext, _: &str, _: Value, _: &Value, _: &mut Value) -> Result<After, Fault> {
        Err(Fault::unknown())
    }
}

pub async fn handle(ctx: &ExtensionContext, command: &str, op: &str, payload: &Value, state: &mut Value) -> CoreResult {
    kit::serve(&Prisma, ctx, command, op, payload, state).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_command_is_there_once_and_explains_its_options() {
        let topics: Vec<&Topic> = SECTIONS.iter().flat_map(|section| section.topics).collect();
        let commands: Vec<String> = topics.iter().flat_map(|topic| topic.forms.iter().map(|(form, _)| command(topic.name, form))).collect();
        assert_eq!((commands.len(), commands.iter().collect::<HashSet<_>>().len()), (42, 42));
        for topic in topics {
            let text = details(topic);
            for (form, about) in topic.forms {
                let flag = form.split([' ', '=', '<']).next().unwrap_or_default();
                assert!(topic.options.iter().any(|(known, _)| known.contains(flag)), "{} {flag}", topic.name);
                assert!(text.contains(about) && !about.is_empty());
            }
        }
    }
}
