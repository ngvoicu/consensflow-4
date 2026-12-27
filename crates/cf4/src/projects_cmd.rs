//! A project on the command line (`cf4 project`), and its folder of specs (`cf4 specs`).

use std::path::Path;

use cf_proto::{BoardCall, SpecVariant};

use crate::args::Command;
use crate::command_line::{no_more, text_of, unknown_command, Line, Shape};

/// What `cf4 project <command>` and `cf4 specs <command>` take.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    match verb {
        ["project", "add"] => Shape {
            values: &["--name", "--harness", "--model", "--effort", "--chief-name"],
            switches: &["--new"],
            ..Shape::default()
        },
        ["project", "thread"] => Shape { values: &["--description"], switches: &["--fork"], ..Shape::default() },
        ["project", "rename" | "describe"] => Shape { text_from: Some(2), ..Shape::default() },
        ["specs", "set"] => {
            Shape { values: &["--folder", "--variant"], switches: &["--on", "--off"], ..Shape::default() }
        }
        ["project", "specs"] => {
            Shape { values: &["--folder", "--variant"], switches: &["--on", "--off", "--follow"], ..Shape::default() }
        }
        _ => Shape::default(),
    }
}

fn variant_of(name: &str) -> Result<SpecVariant, String> {
    SpecVariant::from_name(name)
        .ok_or_else(|| format!("spec variant must be core, core-html, tdd, or tdd-html, not {name}"))
}

/// `cf4 project …` and `cf4 specs …`, given in the folder `cwd`; `remote` on a saved machine.
pub(crate) fn parse(line: &mut Line, verb: &[&str], cwd: &Path, remote: bool) -> Result<Command, String> {
    Ok(match verb {
        ["project", "list"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::ProjectList)
        }
        ["project", "resume"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::ProjectResume)
        }
        ["project", "close"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::ProjectClose)
        }
        ["project", "archive"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::ProjectArchive)
        }
        ["project", "restore"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::ProjectRestore)
        }
        ["project", "remove"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::ProjectRemove)
        }
        ["project", "specs"] => {
            no_more(&line.all, 2, &line.written)?;
            let on_flag = line.switch("--on");
            let off_flag = line.switch("--off");
            let follow_flag = line.switch("--follow");
            if [on_flag, off_flag, follow_flag].into_iter().filter(|b| *b).count() > 1 {
                return Err("choose at most one of --on, --off, or --follow".to_owned());
            }
            let on = if on_flag {
                Some(true)
            } else if off_flag {
                Some(false)
            } else {
                None
            };
            let folder = line.option("--folder").filter(|s| !s.trim().is_empty());
            let variant = line.option_as("--variant", variant_of)?;
            Command::Call(BoardCall::ProjectSpecsSet { on, folder, variant })
        }
        ["specs", "set"] => {
            no_more(&line.all, 2, &line.written)?;
            let on_flag = line.switch("--on");
            let off_flag = line.switch("--off");
            if on_flag == off_flag {
                return Err("pass either --on or --off to `cf4 specs set`".to_owned());
            }
            let folder = line.option("--folder").filter(|s| !s.trim().is_empty());
            let variant = line.option_as("--variant", variant_of)?;
            Command::Call(BoardCall::SpecsSet { on: on_flag, folder, variant })
        }
        ["specs", "tree"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::SpecsTree)
        }
        ["specs"] => {
            no_more(&line.all, 1, "specs")?;
            Command::Call(BoardCall::SpecsGet)
        }
        ["project", "add"] => {
            // One optional folder before `--`; what comes after `--` are the Chief harness's own
            // arguments (`-- <chief-args...>`).
            if line.words.len() > 3 {
                return Err("project add takes one folder".to_owned());
            }
            // From the person's home it goes as it is written, and the host reads it: a
            // shell leaves `~` as it is inside quotes, and joined to where the person is it
            // named a folder of that spelling there.
            let from_home = |dir: &str| dir == "~" || dir.starts_with("~/") || dir.starts_with("~\\");
            let dir = match line.words.get(2) {
                None if remote => {
                    return Err("with --machine, pass the folder path on the remote host explicitly".to_owned());
                }
                None => cwd.to_string_lossy().into_owned(),
                Some(dir) if dir.trim().is_empty() => {
                    return Err("the folder to add is empty; with no folder named, the \
                                one you are in is added"
                        .to_owned());
                }
                // On a remote machine, forward the raw folder string untouched so the remote host
                // resolves `~`, Windows drive letters, or POSIX paths on its own OS (`RM-05`).
                Some(dir) if remote || from_home(dir) => dir.clone(),
                Some(dir) => cwd.join(dir).to_string_lossy().into_owned(),
            };
            let name = line.option("--name");
            let new_project = line.switch("--new");
            let harness = line.option("--harness");
            let model = line.option("--model");
            let effort = line.option("--effort");
            let chief_name = line.option("--chief-name");
            if new_project && harness.is_none() {
                return Err("a new project requires a Chief: pass --harness <harness>".to_owned());
            }
            Command::ProjectAdd {
                dir,
                name,
                new_project,
                harness,
                model,
                effort,
                chief_name,
                chief_args: line.after.clone(),
            }
        }
        ["project", "thread"] => Command::Call(BoardCall::ProjectThreadStart {
            name: text_of(line.all.get(2..).unwrap_or(&[]), "the thread's name")?,
            description: line.option("--description"),
            fork: line.switch("--fork"),
        }),
        // Renames this thread only (workspace/project rename stays in the app).
        ["project", "rename"] => Command::Call(BoardCall::ProjectRename {
            name: text_of(line.all.get(2..).unwrap_or(&[]), "the thread's name")?,
            workspace: false,
        }),
        // Empty takes the description away, so no text is not an error here.
        ["project", "describe"] => {
            Command::Call(BoardCall::ProjectDescribe { description: line.all.get(2..).unwrap_or(&[]).join(" ") })
        }
        ["project", "retry-all"] => {
            no_more(&line.all, 2, &line.written)?;
            Command::Call(BoardCall::ProjectRetryQuota)
        }
        _ => return Err(unknown_command(verb)),
    })
}
