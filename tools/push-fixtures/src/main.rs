//! Writes the wire fixtures the backend's and the dashboard's tests run on.
//!
//! ```sh
//! cargo run -p push-fixtures
//! ```

fn main() -> std::io::Result<()> {
    for (name, contents) in push_fixtures::files() {
        let path = push_fixtures::dir().join(name);
        std::fs::write(&path, contents)?;
        println!("{}", path.display());
    }
    Ok(())
}
