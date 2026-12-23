//! Checks that Rust `#[repr(C)]` types have the same memory layout as the C
//! types they mirror, by compiling and running a probe against the real C
//! headers.
//!
//! A test builds a [`Probe`] with the compiler flags and headers it needs,
//! records each type with [`layout!`] (size, alignment and field offsets),
//! each bitfield with [`Probe::bitfield`] and each constant with
//! [`Probe::constant`], then calls [`Probe::run`]. The probe prints the C
//! values and `run` panics with every mismatch it finds.
//!
//! The C compiler is `$CC`, or `cc` if that is unset.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Expected layout of one type, measured on the Rust side.
struct TypeCheck {
    c_type: String,
    rust_type: &'static str,
    size: usize,
    align: usize,
    fields: Vec<(String, usize)>,
}

struct BitfieldCheck {
    c_type: String,
    c_field: String,
    value: u64,
    rust_bytes: Vec<u8>,
}

struct ConstantCheck {
    c_expr: String,
    rust_value: i128,
}

/// A C layout probe under construction.
pub struct Probe {
    name: String,
    cflags: Vec<String>,
    includes: Vec<String>,
    prelude: Vec<String>,
    types: Vec<TypeCheck>,
    bitfields: Vec<BitfieldCheck>,
    constants: Vec<ConstantCheck>,
}

impl Probe {
    /// `name` names the probe's files in the temporary directory.
    pub fn new(name: &str) -> Self {
        Probe {
            name: name.to_owned(),
            cflags: Vec::new(),
            includes: Vec::new(),
            prelude: Vec::new(),
            types: Vec::new(),
            bitfields: Vec::new(),
            constants: Vec::new(),
        }
    }

    /// Add an include directory. Panics if it does not exist, so a missing
    /// source tree fails loudly instead of skipping the check.
    pub fn include_dir(&mut self, dir: impl AsRef<Path>) -> &mut Self {
        let dir = dir.as_ref();
        assert!(
            dir.is_dir(),
            "C include directory {} not found; the C sources must be checked out next to rust/",
            dir.display()
        );
        self.cflags.push(format!("-I{}", dir.display()));
        self
    }

    /// Add a raw compiler flag.
    pub fn cflag(&mut self, flag: &str) -> &mut Self {
        self.cflags.push(flag.to_owned());
        self
    }

    /// `#include "header"` in the probe, in the order given.
    pub fn header(&mut self, header: &str) -> &mut Self {
        self.includes.push(header.to_owned());
        self
    }

    /// A line of C placed after the includes (e.g. a typedef to probe).
    pub fn prelude(&mut self, line: &str) -> &mut Self {
        self.prelude.push(line.to_owned());
        self
    }

    /// Record a type. Use the [`layout!`] macro rather than calling this.
    pub fn add_type(
        &mut self,
        c_type: &str,
        rust_type: &'static str,
        size: usize,
        align: usize,
        fields: Vec<(String, usize)>,
    ) -> &mut Self {
        self.types.push(TypeCheck {
            c_type: c_type.to_owned(),
            rust_type,
            size,
            align,
            fields,
        });
        self
    }

    /// Check a bitfield: `rust_bytes` is the Rust value, zero-initialised,
    /// with only this field set to `value`; it must equal the bytes of a
    /// zeroed C value after `x.c_field = value`.
    pub fn bitfield(
        &mut self,
        c_type: &str,
        c_field: &str,
        value: u64,
        rust_bytes: Vec<u8>,
    ) -> &mut Self {
        self.bitfields.push(BitfieldCheck {
            c_type: c_type.to_owned(),
            c_field: c_field.to_owned(),
            value,
            rust_bytes,
        });
        self
    }

    /// Check that a C integer constant expression equals `rust_value`.
    pub fn constant(&mut self, c_expr: &str, rust_value: impl Into<i128>) -> &mut Self {
        self.constants.push(ConstantCheck {
            c_expr: c_expr.to_owned(),
            rust_value: rust_value.into(),
        });
        self
    }

    fn source(&self) -> String {
        let mut s = String::new();
        for h in &self.includes {
            writeln!(s, "#include \"{h}\"").unwrap();
        }
        s.push_str("#include <stddef.h>\n#include <stdio.h>\n#include <string.h>\n");
        for l in &self.prelude {
            writeln!(s, "{l}").unwrap();
        }
        s.push_str(
            "static void dump(const char *tag, const void *p, size_t n) {\n\
             \tconst unsigned char *b = p;\n\tprintf(\"%s\", tag);\n\
             \tfor (size_t i = 0; i < n; i++) printf(\" %02x\", b[i]);\n\tprintf(\"\\n\");\n}\n",
        );
        s.push_str("int main(void) {\n");
        for (i, t) in self.types.iter().enumerate() {
            let ty = &t.c_type;
            writeln!(
                s,
                "\tprintf(\"T {i} %zu %zu\\n\", sizeof({ty}), _Alignof({ty}));"
            )
            .unwrap();
            for (j, (f, _)) in t.fields.iter().enumerate() {
                writeln!(s, "\tprintf(\"F {i} {j} %zu\\n\", offsetof({ty}, {f}));").unwrap();
            }
        }
        for (i, b) in self.bitfields.iter().enumerate() {
            writeln!(
                s,
                "\t{{ {ty} x; memset(&x, 0, sizeof(x)); x.{f} = {v}u; dump(\"B {i}\", &x, sizeof(x)); }}",
                ty = b.c_type,
                f = b.c_field,
                v = b.value
            )
            .unwrap();
        }
        for (i, c) in self.constants.iter().enumerate() {
            writeln!(s, "\tprintf(\"C {i} %lld\\n\", (long long)({}));", c.c_expr).unwrap();
        }
        s.push_str("\treturn 0;\n}\n");
        s
    }

    /// Compile and run the probe and compare. Panics listing every mismatch.
    ///
    /// The probe is written to a fixed path, named after this check, in
    /// `CARGO_TARGET_TMPDIR` or the system's temporary directory. Two test
    /// runs at the same time, such as the `sync` and `async` builds, overwrite
    /// each other's probe and can fail with `ExecutableFileBusy`. Run them one
    /// after the other; see `plan/odb.md`.
    pub fn run(&self) {
        let dir = std::env::var_os("CARGO_TARGET_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let src = dir.join(format!("{}.c", self.name));
        let exe = dir.join(&self.name);
        std::fs::write(&src, self.source()).expect("write probe source");

        let cc = std::env::var("CC").unwrap_or_else(|_| "cc".to_owned());
        let out = Command::new(&cc)
            .args(&self.cflags)
            .arg("-o")
            .arg(&exe)
            .arg(&src)
            .output()
            .unwrap_or_else(|e| panic!("could not run C compiler `{cc}`: {e}"));
        assert!(
            out.status.success(),
            "compiling {} failed:\n{}",
            src.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        let out = Command::new(&exe).output().expect("run probe");
        assert!(out.status.success(), "probe {} failed", exe.display());
        let stdout = String::from_utf8(out.stdout).expect("probe output is UTF-8");

        let mut errors = Vec::new();
        for line in stdout.lines() {
            let w: Vec<&str> = line.split_whitespace().collect();
            let num = |k: usize| w[k].parse::<usize>().unwrap();
            match w[0] {
                "T" => {
                    let t = &self.types[num(1)];
                    let (size, align) = (num(2), num(3));
                    if size != t.size {
                        errors.push(format!(
                            "{} / {}: size C {size}, Rust {}",
                            t.c_type, t.rust_type, t.size
                        ));
                    }
                    if align != t.align {
                        errors.push(format!(
                            "{} / {}: align C {align}, Rust {}",
                            t.c_type, t.rust_type, t.align
                        ));
                    }
                }
                "F" => {
                    let t = &self.types[num(1)];
                    let (f, rust_off) = &t.fields[num(2)];
                    let off = num(3);
                    if off != *rust_off {
                        errors.push(format!(
                            "{}.{f} / {}: offset C {off}, Rust {rust_off}",
                            t.c_type, t.rust_type
                        ));
                    }
                }
                "B" => {
                    let b = &self.bitfields[num(1)];
                    let c_bytes: Vec<u8> = w[2..]
                        .iter()
                        .map(|x| u8::from_str_radix(x, 16).unwrap())
                        .collect();
                    if c_bytes != b.rust_bytes {
                        errors.push(format!(
                            "{}.{} = {}: C bytes {:02x?}, Rust bytes {:02x?}",
                            b.c_type, b.c_field, b.value, c_bytes, b.rust_bytes
                        ));
                    }
                }
                "C" => {
                    let c = &self.constants[num(1)];
                    let v: i128 = w[2].parse().unwrap();
                    if v != c.rust_value {
                        errors.push(format!("{}: C {v}, Rust {}", c.c_expr, c.rust_value));
                    }
                }
                _ => panic!("unexpected probe output: {line}"),
            }
        }
        let checked = self.types.len()
            + self.types.iter().map(|t| t.fields.len()).sum::<usize>()
            + self.bitfields.len()
            + self.constants.len();
        assert!(
            errors.is_empty(),
            "{} layout mismatches:\n  {}",
            errors.len(),
            errors.join("\n  ")
        );
        eprintln!(
            "{}: {} types, {checked} checks, all match the C layout",
            self.name,
            self.types.len()
        );
    }
}

/// The bytes of a value, for [`Probe::bitfield`].
pub fn bytes_of<T>(value: &T) -> Vec<u8> {
    // SAFETY: reading the bytes of a fully initialised value of a
    // zero-initialised #[repr(C)] type; padding was zeroed by `zeroed`.
    unsafe { std::slice::from_raw_parts(value as *const T as *const u8, size_of::<T>()).to_vec() }
}

/// A C string literal holding `bytes`, for C expressions in a [`Probe`].
/// Bytes other than printable ASCII, `"` and `\` are three-digit octal
/// escapes, which cannot run into the next character.
pub fn c_string(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() + 2);
    s.push('"');
    for &b in bytes {
        if b == b' ' || b.is_ascii_graphic() && b != b'"' && b != b'\\' {
            s.push(char::from(b));
        } else {
            write!(s, "\\{b:03o}").unwrap();
        }
    }
    s.push('"');
    s
}

/// Record a type's size, alignment and field offsets on a [`Probe`].
///
/// ```ignore
/// layout!(probe, Strbuf = "struct strbuf" { alloc, len, buf });
/// layout!(probe, GitOid = "git_oid" { type_ => "type", id });
/// ```
#[macro_export]
macro_rules! layout {
    ($probe:expr, $rust:ty = $c:literal { $($field:ident $(=> $cfield:literal)?),* $(,)? }) => {
        $probe.add_type(
            $c,
            stringify!($rust),
            ::core::mem::size_of::<$rust>(),
            ::core::mem::align_of::<$rust>(),
            vec![$((
                $crate::layout!(@name $field $(=> $cfield)?).to_string(),
                ::core::mem::offset_of!($rust, $field),
            )),*],
        )
    };
    (@name $field:ident) => { stringify!($field) };
    (@name $field:ident => $cfield:literal) => { $cfield };
}
