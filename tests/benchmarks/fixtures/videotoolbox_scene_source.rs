mod desktop_scenes;
use desktop_scenes::{DesktopCorpus, DIGITS, FRAMES, H, W};
use std::io::{self, Read, Write};

fn squared(a: &[u8], b: &[u8]) -> u64 {
    a.iter()
        .zip(b)
        .map(|(&a, &b)| {
            let d = i32::from(a) - i32::from(b);
            (d * d) as u64
        })
        .sum()
}

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    assert_eq!(args.len(), 2);
    let corpus = DesktopCorpus::new();
    let mut reference = vec![0; W * H * 3 / 2];
    let mut decoded = vec![0; reference.len()];
    let mut input = io::stdin().lock();
    let mut output = io::BufWriter::new(io::stdout().lock());
    let mut error_y = 0u64;
    let mut error_uv = 0u64;
    let mut correct = [false; FRAMES.div_ceil(5)];
    let mut stroke_errors = 0;
    for idx in 0..FRAMES {
        corpus.draw(&args[1], idx, &mut reference);
        match args[0].as_str() {
            "emit" => output.write_all(&reference)?,
            "score" => {
                input.read_exact(&mut decoded)?;
                error_y += squared(&reference[..W * H], &decoded[..W * H]);
                error_uv += squared(&reference[W * H..], &decoded[W * H..]);
                if args[1] == "typing" {
                    let digit = idx / 5;
                    let mut valid = true;
                    for (dy, bits) in DIGITS[digit % 10].iter().enumerate() {
                        for dx in 0..3 {
                            let n = (28 + dy * 2) * W + 45 + digit * 12 + dx * 2;
                            if (decoded[n] < 128) != (bits & (4 >> dx) != 0) {
                                valid = false;
                                stroke_errors += 1;
                            }
                        }
                    }
                    correct[digit] |= valid;
                }
            }
            _ => panic!("unknown mode"),
        }
    }
    if args[0] == "score" {
        assert_eq!(input.read(&mut [0])?, 0);
        writeln!(
            output,
            "{} {} {} {} {}",
            FRAMES,
            error_y,
            error_uv,
            correct.iter().filter(|&&c| c).count(),
            stroke_errors
        )?;
    }
    Ok(())
}
