//! Run with cargo run --release -p translations --example offline
use translations::{Error, Translator};

fn main() -> Result<(), Error> {
    let mut translator = Translator::from_dir("references/models/es-en")?;
    assert_eq!(translator.translate("Hola, mundo.")?, "Hi, world.");
    assert_eq!(
        translator.translate("Esta es una prueba de traducción.")?,
        "This is a translation test."
    );
    Ok(())
}
