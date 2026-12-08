//! Decoding of literal token text (translation phase 7).

/// Integer literal suffix information.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IntSuffix {
    pub unsigned: bool,
    /// 0 = none, 1 = `l`, 2 = `ll`.
    pub long: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntBase {
    Decimal,
    Octal,
    Hex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IntLit {
    pub value: u64,
    pub base: IntBase,
    pub suffix: IntSuffix,
    /// GNU imaginary constant (`2i`, `2j`, with `u`/`l` in any order): of
    /// a complex integer type, which frcc does not have (sema: E0900).
    pub imaginary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatSuffix {
    None,
    F,
    L,
}

pub use frc_float::F80;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FloatLit {
    /// The value rounded to `float` (stored exactly) or `double`; for an
    /// `L` suffix, its `double` rounding (diagnostics, dumps).
    pub value: f64,
    pub suffix: FloatSuffix,
    /// The `long double` value of a literal with an `L` suffix.
    pub long: Option<F80>,
    /// GNU imaginary constant (G13): an `i`, `I`, `j` or `J` before or
    /// after the `f`/`l` suffix (`1.0iF`, glibc's `_Complex_I`). The value
    /// is the imaginary part of a complex constant whose real part is zero.
    pub imaginary: bool,
}

/// Remove the one imaginary letter (`i`, `I`, `j`, `J`) from a literal's
/// suffix: the suffix without it, and whether it was there. More than one
/// is left in place (an invalid suffix).
fn strip_imaginary(suffix: &str) -> (String, bool) {
    let is_imag = |c: char| matches!(c, 'i' | 'I' | 'j' | 'J');
    if suffix.chars().filter(|&c| is_imag(c)).count() != 1 {
        return (suffix.to_string(), false);
    }
    (suffix.chars().filter(|&c| !is_imag(c)).collect(), true)
}

/// Encoding prefix of a string or character literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// Plain (narrow) literal, also `u8"..."`.
    Narrow,
    /// `L"..."`
    Wide,
    /// `u"..."`
    Utf16,
    /// `U"..."`
    Utf32,
}

/// Parse the text of an integer literal token.
pub fn parse_int(text: &str) -> Result<IntLit, String> {
    let b = text.as_bytes();
    let (base, digits_start) = if b.len() > 1 && b[0] == b'0' && (b[1] == b'x' || b[1] == b'X') {
        (IntBase::Hex, 2)
    } else if !b.is_empty() && b[0] == b'0' {
        (IntBase::Octal, 1)
    } else {
        (IntBase::Decimal, 0)
    };
    let radix = match base {
        IntBase::Decimal => 10,
        IntBase::Octal => 8,
        IntBase::Hex => 16,
    };
    let mut i = digits_start;
    let mut value: u64 = 0;
    let mut any = false;
    while i < b.len() {
        let d = match (b[i] as char).to_digit(radix) {
            Some(d) => d,
            None => break,
        };
        value = value
            .checked_mul(u64::from(radix))
            .and_then(|v| v.checked_add(u64::from(d)))
            .ok_or_else(|| format!("integer literal '{text}' is too large for any integer type"))?;
        any = true;
        i += 1;
    }
    if !any && base != IntBase::Octal {
        return Err(format!("invalid integer literal '{text}'"));
    }
    let mut suffix = IntSuffix::default();
    let (rest, imaginary) = strip_imaginary(&text[i..]);
    match rest.as_str() {
        "" => {}
        "u" | "U" => suffix.unsigned = true,
        "l" | "L" => suffix.long = 1,
        "ll" | "LL" => suffix.long = 2,
        "ul" | "uL" | "Ul" | "UL" | "lu" | "lU" | "Lu" | "LU" => {
            suffix.unsigned = true;
            suffix.long = 1;
        }
        "ull" | "uLL" | "Ull" | "ULL" | "llu" | "llU" | "LLu" | "LLU" => {
            suffix.unsigned = true;
            suffix.long = 2;
        }
        _ => return Err(format!("invalid suffix '{}' on integer literal", &text[i..])),
    }
    Ok(IntLit { value, base, suffix, imaginary })
}

/// Parse the text of a floating literal token. The value is rounded once,
/// directly to the literal's type: `float` for an `f` suffix (stored
/// exactly in the `f64`), `double` otherwise; an `L` literal also gets its
/// `long double` value (`long`, by `frc_float::F80::parse`).
pub fn parse_float(text: &str) -> Result<FloatLit, String> {
    // The suffix letters follow the last digit or `.` (a hexadecimal
    // literal ends with its decimal exponent before them).
    let letters = text.len() - text.trim_end_matches(|c: char| c.is_ascii_alphabetic()).len();
    let (rest, imaginary) = strip_imaginary(&text[text.len() - letters..]);
    let unimag = format!("{}{rest}", &text[..text.len() - letters]);
    let text = if imaginary { unimag.as_str() } else { text };
    let (body, suffix) = match text.as_bytes().last() {
        Some(b'f' | b'F') => (&text[..text.len() - 1], FloatSuffix::F),
        Some(b'l' | b'L') => (&text[..text.len() - 1], FloatSuffix::L),
        _ => (text, FloatSuffix::None),
    };
    let invalid = || format!("invalid floating literal '{text}'");
    let value = if body.starts_with("0x") || body.starts_with("0X") {
        // Hexadecimal: exact digits, one rounding (frc-float).
        if suffix == FloatSuffix::F {
            frc_float::parse_f32(body).map(f64::from)
        } else {
            frc_float::parse_f64(body)
        }
        .map_err(|e| e.to_string())?
    } else {
        // Rust's decimal parsers round correctly, to `f32` and `f64`
        // directly. They accept things C does not ("inf", "nan",
        // underscores): only digits, '.', exponents and signs pass.
        if !body.bytes().all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'e' | b'E' | b'+' | b'-')) {
            return Err(invalid());
        }
        if suffix == FloatSuffix::F {
            body.parse::<f32>().map(f64::from).map_err(|_| invalid())?
        } else {
            body.parse::<f64>().map_err(|_| invalid())?
        }
    };
    let long = if suffix == FloatSuffix::L { Some(F80::parse(body).map_err(|e| e.to_string())?) } else { None };
    Ok(FloatLit { value, suffix, long, imaginary })
}

/// Split off an encoding prefix from a quoted literal's text.
fn split_prefix(text: &str) -> (Encoding, &str) {
    if let Some(r) = text.strip_prefix("u8") {
        (Encoding::Narrow, r)
    } else if let Some(r) = text.strip_prefix('L') {
        (Encoding::Wide, r)
    } else if let Some(r) = text.strip_prefix('u') {
        (Encoding::Utf16, r)
    } else if let Some(r) = text.strip_prefix('U') {
        (Encoding::Utf32, r)
    } else {
        (Encoding::Narrow, text)
    }
}

/// Decode the escapes inside a quoted body (without the quotes) into code
/// units. For narrow literals each unit is a byte (values > 255 are errors
/// for simple escapes; `\u` escapes are UTF-8 encoded).
fn unescape(body: &str, narrow: bool) -> Result<Vec<u32>, String> {
    let b = body.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c != b'\\' {
            // Copy one UTF-8 scalar.
            let s = &body[i..];
            let ch = s.chars().next().expect("non-empty");
            if narrow {
                let mut buf = [0u8; 4];
                for &u in ch.encode_utf8(&mut buf).as_bytes() {
                    out.push(u32::from(u));
                }
            } else {
                out.push(ch as u32);
            }
            i += ch.len_utf8();
            continue;
        }
        i += 1;
        let e = *b.get(i).ok_or("incomplete escape sequence")?;
        i += 1;
        let v: u32 = match e {
            b'n' => 10,
            b't' => 9,
            b'r' => 13,
            b'a' => 7,
            b'b' => 8,
            b'f' => 12,
            b'v' => 11,
            b'e' => 27, // GNU extension, widely used.
            b'\\' => u32::from(b'\\'),
            b'\'' => u32::from(b'\''),
            b'"' => u32::from(b'"'),
            b'?' => u32::from(b'?'),
            b'\n' => continue, // line splice inside literal
            b'0'..=b'7' => {
                let mut v = u32::from(e - b'0');
                let mut n = 1;
                while n < 3 && i < b.len() && (b'0'..=b'7').contains(&b[i]) {
                    v = v * 8 + u32::from(b[i] - b'0');
                    i += 1;
                    n += 1;
                }
                if narrow && v > 255 {
                    return Err(format!("octal escape sequence out of range (\\{v:o})"));
                }
                v
            }
            b'x' => {
                let mut v: u32 = 0;
                let mut n = 0;
                while i < b.len() && b[i].is_ascii_hexdigit() {
                    v = v.checked_mul(16).ok_or("hex escape sequence out of range")?
                        + (b[i] as char).to_digit(16).expect("hex digit");
                    i += 1;
                    n += 1;
                }
                if n == 0 {
                    return Err("\\x used with no following hex digits".to_string());
                }
                if narrow && v > 255 {
                    return Err(format!("hex escape sequence out of range (\\x{v:x})"));
                }
                v
            }
            b'u' | b'U' => {
                let want = if e == b'u' { 4 } else { 8 };
                if i + want > b.len() || !b[i..i + want].iter().all(u8::is_ascii_hexdigit) {
                    return Err(format!("\\{} requires exactly {want} hex digits", e as char));
                }
                let v = u32::from_str_radix(&body[i..i + want], 16).expect("hex digits");
                i += want;
                let ch = char::from_u32(v).ok_or_else(|| format!("invalid universal character \\{}{v:0width$x}", e as char, width = want))?;
                if narrow {
                    let mut buf = [0u8; 4];
                    for &u in ch.encode_utf8(&mut buf).as_bytes() {
                        out.push(u32::from(u));
                    }
                    continue;
                }
                v
            }
            other => return Err(format!("unknown escape sequence '\\{}'", other as char)),
        };
        out.push(v);
    }
    Ok(out)
}

/// Decode a string literal token's text (including quotes and prefix) into
/// bytes (narrow) and its encoding. Only narrow strings are supported for
/// code generation today; wide encodings are decoded but reported by callers.
pub fn parse_string(text: &str) -> Result<(Encoding, Vec<u8>), String> {
    let (enc, rest) = split_prefix(text);
    let body = rest
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .ok_or("malformed string literal")?;
    let units = unescape(body, enc == Encoding::Narrow)?;
    if enc != Encoding::Narrow {
        return Err("wide and UTF-16/32 string literals are not supported yet".to_string());
    }
    Ok((enc, units.into_iter().map(|u| u as u8).collect()))
}

/// Decode a character literal into its integer value (as `int` semantics for
/// narrow literals: multi-character constants accumulate like GCC).
pub fn parse_char(text: &str) -> Result<(Encoding, i64), String> {
    let (enc, rest) = split_prefix(text);
    let body = rest
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .ok_or("malformed character literal")?;
    let units = unescape(body, enc == Encoding::Narrow)?;
    if units.is_empty() {
        return Err("empty character constant".to_string());
    }
    match enc {
        Encoding::Narrow => {
            if units.len() == 1 {
                // Plain `char` is signed on x86-64; a byte >= 128 is negative.
                return Ok((enc, i64::from(units[0] as u8 as i8)));
            }
            if units.len() > 4 {
                return Err("character constant too long for its type".to_string());
            }
            let mut v: u32 = 0;
            for u in units {
                v = (v << 8) | (u & 0xff);
            }
            Ok((enc, i64::from(v as i32)))
        }
        _ => {
            if units.len() != 1 {
                return Err("multi-character wide constants are not supported".to_string());
            }
            Ok((enc, i64::from(units[0])))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ints() {
        let l = parse_int("123").unwrap();
        assert_eq!((l.value, l.base, l.suffix), (123, IntBase::Decimal, IntSuffix::default()));
        assert_eq!(parse_int("0").unwrap().value, 0);
        assert_eq!(parse_int("0").unwrap().base, IntBase::Octal);
        assert_eq!(parse_int("0777").unwrap().value, 0o777);
        assert_eq!(parse_int("0x1F").unwrap().value, 31);
        let l = parse_int("10ULL").unwrap();
        assert_eq!(l.suffix, IntSuffix { unsigned: true, long: 2 });
        assert_eq!(parse_int("5lu").unwrap().suffix, IntSuffix { unsigned: true, long: 1 });
        assert_eq!(parse_int("18446744073709551615").unwrap().value, u64::MAX);
        assert!(parse_int("18446744073709551616").is_err());
        assert!(parse_int("12abc").is_err());
        assert!(parse_int("08").is_err());
        assert!(parse_int("0x").is_err());
    }

    #[test]
    fn floats() {
        assert_eq!(parse_float("1.5").unwrap().value, 1.5);
        assert_eq!(parse_float(".5").unwrap().value, 0.5);
        assert_eq!(parse_float("1.").unwrap().value, 1.0);
        assert_eq!(parse_float("1e3").unwrap().value, 1000.0);
        assert_eq!(parse_float("1.5f").unwrap().suffix, FloatSuffix::F);
        assert_eq!(parse_float("2.0L").unwrap().suffix, FloatSuffix::L);
        assert_eq!(parse_float("0x1p4").unwrap().value, 16.0);
        assert_eq!(parse_float("0x1.8p1").unwrap().value, 3.0);
        assert!(parse_float("0x1.8").is_err());
        assert!(parse_float("1.2.3").is_err());
    }

    /// Regressions (docs/COMPAT_AUDIT.md): hexadecimal literals lost the
    /// subnormal range and the sticky bit, `float` literals were rounded
    /// twice (to `double`, then to `float`). Expected values from gcc 13.
    #[test]
    fn floats_round_once_to_their_type() {
        let bits = |s: &str| parse_float(s).unwrap().value.to_bits();
        let fbits = |s: &str| (parse_float(s).unwrap().value as f32).to_bits();
        assert_eq!(bits("0x1p-1074"), 1);
        assert_eq!(bits("0x1.000000000000081p0"), 0x3ff0_0000_0000_0001);
        assert_eq!(bits("0x1.fffffffffffff8p0"), 0x4000_0000_0000_0000);
        assert_eq!(bits("0x.0000000000001p-1022"), 1);
        assert_eq!(fbits("1.0000000596046447753906250001f"), 0x3f80_0001);
        assert_eq!(fbits("1.00000005960464477539062499f"), 0x3f80_0000);
        assert_eq!(fbits("0x1.000001000000000000001p0f"), 0x3f80_0001);
        assert_eq!(fbits("0x1p-149f"), 1);
        // A float literal's value is exactly a float.
        assert_eq!(parse_float("0.1f").unwrap().value, f64::from(0.1f32));
        assert!(parse_float("0x1.8f").is_err(), "hex needs an exponent");
        assert!(parse_float("1e+f").is_err());
    }

    #[test]
    fn strings() {
        assert_eq!(parse_string(r#""abc""#).unwrap().1, b"abc");
        assert_eq!(parse_string(r#""a\nb\0""#).unwrap().1, b"a\nb\0");
        assert_eq!(parse_string(r#""\x41\102\"""#).unwrap().1, b"AB\"");
        assert_eq!(parse_string(r#""é""#).unwrap().1, "é".as_bytes());
        assert_eq!(parse_string("\"ż\"").unwrap().1, "ż".as_bytes());
        assert_eq!(parse_string(r#"u8"x""#).unwrap().1, b"x");
        assert!(parse_string(r#"L"x""#).is_err());
        assert!(parse_string(r#""\q""#).is_err());
        assert!(parse_string(r#""\x""#).is_err());
        assert!(parse_string(r#""\400""#).is_err());
    }

    #[test]
    fn chars() {
        assert_eq!(parse_char("'a'").unwrap().1, 97);
        assert_eq!(parse_char(r"'\n'").unwrap().1, 10);
        assert_eq!(parse_char(r"'\''").unwrap().1, 39);
        assert_eq!(parse_char(r"'\0'").unwrap().1, 0);
        assert_eq!(parse_char(r"'\xff'").unwrap().1, -1);
        assert_eq!(parse_char("'ab'").unwrap().1, 0x6162);
        assert_eq!(parse_char("L'a'").unwrap(), (Encoding::Wide, 97));
        assert!(parse_char("''").is_err());
        assert!(parse_char("'abcde'").is_err());
    }
}
