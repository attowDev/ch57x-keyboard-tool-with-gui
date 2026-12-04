use std::io::{BufReader, Read, StdinLock};

use ch57x_keyboard_tool::config::Config;
use ch57x_keyboard_tool::device;
use ch57x_keyboard_tool::keyboard::{MediaCode, Modifier, WellKnownCode};
use ch57x_keyboard_tool::options::{Command, ConfigParams, LedCommand, Options, ReadCommand, TestLedCommand};
use ch57x_keyboard_tool::readback;

use anyhow::{Context as _, Result};
use clap::Parser as _;
use itertools::Itertools as _;
use strum::EnumMessage as _;
use strum::IntoEnumIterator as _;

fn main() -> Result<()> {
    env_logger::init();
    let options = Options::parse();

    match options.command {
        Command::ShowKeys => {
            println!("Modifiers: ");
            for m in Modifier::iter() {
                println!(" - {}", m.get_serializations().iter().join(" / "));
            }

            println!();
            println!("Keys:");
            for c in WellKnownCode::iter() {
                println!(" - {c}");
            }

            println!();
            println!("Custom key syntax (use decimal code): <110>");

            println!();
            println!("Media keys:");
            for c in MediaCode::iter() {
                println!(" - {}", c.get_serializations().iter().join(" / "));
            }

            println!();
            println!("Mouse actions:");
            println!(" - wheel(-100)");
            println!(" - click(left+right)");
            println!(" - move(5,0)");
            println!(" - drag(left+right,0,5)");
        }

        Command::Validate(params) => {
            let config: Config = load_config(&params)
                .context("load mapping config")?;
            let _ = config.render().context("render mappings config")?;
            println!("config is valid 👌")
        }

        Command::Upload(params) => {
            let config: Config = load_config(&params)
                .context("load mapping config")?;
            for note in device::upload(config, &options.devel_options)? {
                // Keep the old behaviour: only warnings go to stderr, success is silent.
                if note.starts_with('⚠') {
                    eprintln!("{note}");
                }
            }
        }

        Command::Led(LedCommand { model, args }) => {
            device::set_led(model, args, &options.devel_options)?;
        }

        Command::Read(ReadCommand { model, layout }) => {
            let result = readback::read_mapping(&options.devel_options, model)?;
            for note in &result.notes {
                eprintln!("⚠️ {note}");
            }
            if layout.is_none() {
                let (r, c) = readback::guess_layout(result.keys);
                eprintln!(
                    "Keyboard reports {} keys and {} knobs; assuming {r}x{c} layout (use --layout to change).",
                    result.keys, result.knobs
                );
            }
            print!("{}", result.to_yaml(layout));
        }

        Command::TestLed(TestLedCommand { model, args }) => {
            // Create driver without USB device initialization
            let len = device::test_led(model, args)?;
            println!("Generated {len} bytes of data");
        }
    }

    Ok(())
}

fn load_config(params: &ConfigParams) -> Result<Config> {
    // Load and validate mapping.
    let mut stdin_reader: BufReader<StdinLock<'static>>;
    let mut file_reader: BufReader<std::fs::File>;
    let reader: &mut dyn Read = match &params.config_path {
        Some(path) => {
            let file = std::fs::File::open(path).context("open config file")?;
            file_reader = BufReader::new(file);
            &mut file_reader
        }
        None => {
            stdin_reader = BufReader::new(std::io::stdin().lock());
            &mut stdin_reader
        }
    };
    Ok(serde_yaml::from_reader(reader)?)
}
