//! Lists `migrations/` for `src/migrate.rs`, so adding a migration touches no line another branch touches.

#[path = "src/migration_names.rs"]
mod migration_names;

use std::error::Error;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

fn main() -> std::io::Result<()> {
    let mut cargo = std::io::stdout().lock();
    writeln!(cargo, "cargo::rerun-if-changed=migrations")?;
    if let Err(problem) = write_list() {
        writeln!(cargo, "cargo::error={problem}")?;
    }
    Ok(())
}

/// Writes the migrations as one array expression to `migrations.rs` in the build's output folder.
fn write_list() -> Result<(), Box<dyn Error>> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let mut list = String::from("&[\n");
    for name in migration_names::in_order(&files(&root.join("migrations"))?)
        .map_err(|problem| problem.to_string())?
    {
        writeln!(
            list,
            "    Migration {{ name: \"{name}\", sql: include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \
             \"/migrations/{name}.sql\")) }},"
        )?;
    }
    list.push(']');
    std::fs::write(
        Path::new(&std::env::var("OUT_DIR")?).join("migrations.rs"),
        list,
    )?;
    Ok(())
}

/// The names of the files in `dir`, without the hidden ones an editor or a file manager leaves.
fn files(dir: &Path) -> Result<Vec<String>, Box<dyn Error>> {
    let mut names = Vec::new();
    let entries =
        std::fs::read_dir(dir).map_err(|error| format!("reading {}: {error}", dir.display()))?;
    for entry in entries {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') {
            names.push(name);
        }
    }
    Ok(names)
}
