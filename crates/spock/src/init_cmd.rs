//! Create a complete starter configuration without clobbering any existing destination.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Directory in which to create spock.toml; creates the directory if needed.
    #[arg(value_name = "DIR", default_value = ".")]
    directory: PathBuf,
}

pub(crate) fn run(args: Args) -> ExitCode {
    let path = args.directory.join(crate::config::NAME);
    match create(&args.directory, &path) {
        Ok(()) => {
            let display = path.strip_prefix(".").unwrap_or(&path);
            let text = format!(
                "created {}\n\nnext steps:\n  \
                 write a spec under ./spec, for example spec/counter.spock\n  \
                 run `spock` to check ./spec, or `spock check spec/counter.spock`\n  \
                 run `spock skill` for the coding-agent guide, or `spock --help` for all commands\n",
                display.display()
            );
            match io::stdout().lock().write_all(text.as_bytes()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("error: couldn't report the created configuration: {error}");
                    ExitCode::from(crate::SPEC_ERROR)
                }
            }
        }
        Err(error) => {
            eprintln!("error: {}: {error}", path.display());
            ExitCode::from(crate::SPEC_ERROR)
        }
    }
}

fn create(directory: &Path, path: &Path) -> io::Result<()> {
    fs::create_dir_all(directory)?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(crate::config::STARTER.as_bytes())?;
    staged.as_file().sync_all()?;
    // Unlike rename or persist, this refuses existing files, directories and symlinks.
    staged.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}
