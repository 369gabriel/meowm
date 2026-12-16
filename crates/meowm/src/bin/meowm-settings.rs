//! `meowm-settings`: opens meowm's settings window. meowm-shell draws it;
//! this only asks the running meowm to show it.

use std::process::ExitCode;

use meowm_ipc::{Action, Request, ShellAction, client::Connection};

fn main() -> ExitCode {
    let request = Request::Action(Action::Shell(ShellAction::Settings));
    let reply = Connection::connect().and_then(|mut c| c.send(&request));
    match reply {
        Ok(Ok(_)) => ExitCode::SUCCESS,
        Ok(Err(err)) => {
            eprintln!("meowm-settings: {err}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("meowm-settings: cannot reach meowm ({err}); is it running?");
            ExitCode::FAILURE
        }
    }
}
