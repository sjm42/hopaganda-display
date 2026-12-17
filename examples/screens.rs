// SPDX-License-Identifier: MIT
//! Write PNG previews of the local screens, to check them on Linux without a panel refresh.
//!
//! `cargo +stable run --target "$(rustc +stable --print host-tuple)" --example screens -- <output directory>`

use std::{env, fs, path::PathBuf, process::ExitCode};

use hopaganda_display::screens;

fn main() -> ExitCode {
    let Some(dir) = env::args().nth(1).map(PathBuf::from) else {
        eprintln!("Usage: screens <output directory>");
        return ExitCode::FAILURE;
    };
    let lines = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let screens = [
        (
            "identification",
            screens::text_screen(
                "HOPAGANDA",
                &lines(&[
                    "Display 0a1b2c3d4e5f",
                    "Not paired with a relay",
                    "",
                    "Firmware 0.1.0",
                    "Hold LEFT + MIDDLE 3 s",
                    "for maintenance",
                ]),
            ),
        ),
        (
            "diagnostics",
            screens::text_screen(
                "DIAGNOSTICS",
                &lines(&[
                    "ID 0a1b2c3d4e5f",
                    "Firmware 0.1.0",
                    "Start button wake #12",
                    "Uptime 3 s, slot ota_0",
                    "Last refresh 33015 ms",
                    "Wi-Fi off",
                    "Battery: not measured",
                    "Image r1 8a3140ea3d4e",
                    "Shown r1 (upload)",
                ]),
            ),
        ),
        (
            "maintenance",
            screens::text_screen(
                "MAINTENANCE",
                &lines(&[
                    "Wi-Fi Hopaganda-D-3d4e5f",
                    "Password K7M2QX9D",
                    "Open http://10.42.42.1/",
                    "",
                    "Press LEFT to leave",
                ]),
            ),
        ),
        (
            "invalid",
            screens::text_screen(
                "IMAGE INVALID",
                &lines(&[
                    "Display 0a1b2c3d4e5f",
                    "The stored image failed",
                    "verification. Send a",
                    "complete image again.",
                ]),
            ),
        ),
        ("test-pattern", screens::test_pattern()),
    ];
    for (name, frame) in screens {
        let path = dir.join(format!("{name}.png"));
        let written = frame
            .map_err(|e| format!("{e:?}"))
            .and_then(|frame| frame.to_png().map_err(|e| e.to_string()))
            .and_then(|png| fs::write(&path, png).map_err(|e| e.to_string()));
        if let Err(error) = written {
            eprintln!("{name}: {error}");
            return ExitCode::FAILURE;
        }
        println!("{}", path.display());
    }
    ExitCode::SUCCESS
}
