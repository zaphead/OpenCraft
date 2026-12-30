//! A server without a window: what happens is printed, and commands are read
//! line by line.

use std::io::BufRead;
use std::time::Duration;

use anyhow::Result;
use oc_protocol::ChatKind;
use oc_update::{Status, Updater};

use crate::hosting::Hosting;
use crate::menu::PlayRequest;

/// Runs until it's told to stop.
pub fn run(req: &PlayRequest, threads: usize, updater: &Updater) -> Result<()> {
    let mut h = Hosting::open(req, threads)?;
    updater.say_started();
    updater.check();
    let (invite, everywhere) = h.invite();
    println!("Serving \"{}\" with OpenCraft {}.", h.name, oc_update::VERSION);
    println!("Invite: {invite}");
    if !everywhere {
        println!("The invite only works on your own network. To let anyone else join, add your public address in the server window, or as \"address\" in server/server.json.");
    }
    if let Some(why) = &h.shut {
        println!("{why}");
    }
    println!("Type \"help\" for commands, or \"stop\" to shut down.");

    let (tx, typed) = crossbeam_channel::unbounded();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let mut seen = 0;
    let mut told = false;
    while !crate::asked_to_quit() {
        let (total, lines) = h.door.board.news(seen);
        seen = total;
        for (kind, text) in lines {
            println!("{}{text}", if kind == ChatKind::Error { "! " } else { "" });
        }
        match typed.recv_timeout(Duration::from_millis(100)) {
            Ok(line) if ["stop", "/stop", "quit", "exit"].contains(&line.trim()) => break,
            Ok(line) if !line.trim().is_empty() => h.command(line),
            Ok(_) => {}
            // Nobody at the other end: it goes on all the same.
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(100)),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
        }
        // Taking a new version would leave this terminal behind, so that's
        // for a person to do, or for the window.
        h.tend(updater);
        if updater.status() == Status::Ready && !told {
            told = true;
            println!("The update is ready. Open this server in its window to install it.");
        }
    }
    println!("Saving the world and shutting down.");
    Ok(())
}
