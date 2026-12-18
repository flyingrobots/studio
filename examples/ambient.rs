//! Write ten seconds of stereo audio to standard output.
use std::io::{self, Write};
use studio_dsp::{AmbientEngine, AmbientParams};

fn main() -> io::Result<()> {
    let mut engine = AmbientEngine::new(44_100, AmbientParams::default());
    io::stdout().lock().write_all(&engine.render_wav(441_000))
}
