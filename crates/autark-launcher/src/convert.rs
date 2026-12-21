//! Unit conversion typed into the launcher: `5 km in mi`, `100 f to c`, `2 cups ml`. Length, mass, volume, area, time, speed,
//! data and temperature. A query that is not a number, a unit and another unit of the same kind is not one, and the launcher
//! shows nothing for it.

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Length,
    Mass,
    Volume,
    Area,
    Time,
    Speed,
    Data,
    Temperature,
}

/// A unit: what it is, its size in the kind's base unit (metre, kilogram, litre, square metre, second, metre per second,
/// byte), and what the answer calls it. Temperature is worked out apart, as it does not scale.
struct Unit {
    names: &'static [&'static str],
    kind: Kind,
    size: f64,
    label: &'static str,
}

const fn unit(names: &'static [&'static str], kind: Kind, size: f64, label: &'static str) -> Unit {
    Unit {
        names,
        kind,
        size,
        label,
    }
}

const UNITS: &[Unit] = &[
    unit(
        &[
            "mm",
            "millimeter",
            "millimeters",
            "millimetre",
            "millimetres",
        ],
        Kind::Length,
        0.001,
        "mm",
    ),
    unit(
        &[
            "cm",
            "centimeter",
            "centimeters",
            "centimetre",
            "centimetres",
        ],
        Kind::Length,
        0.01,
        "cm",
    ),
    unit(
        &["m", "meter", "meters", "metre", "metres"],
        Kind::Length,
        1.0,
        "m",
    ),
    unit(
        &["km", "kilometer", "kilometers", "kilometre", "kilometres"],
        Kind::Length,
        1000.0,
        "km",
    ),
    unit(&["in", "inch", "inches", "\""], Kind::Length, 0.0254, "in"),
    unit(&["ft", "foot", "feet", "'"], Kind::Length, 0.3048, "ft"),
    unit(&["yd", "yard", "yards"], Kind::Length, 0.9144, "yd"),
    unit(&["mi", "mile", "miles"], Kind::Length, 1609.344, "mi"),
    unit(
        &["nmi", "nautical mile", "nautical miles"],
        Kind::Length,
        1852.0,
        "nmi",
    ),
    unit(
        &["mg", "milligram", "milligrams"],
        Kind::Mass,
        0.000_001,
        "mg",
    ),
    unit(&["g", "gram", "grams"], Kind::Mass, 0.001, "g"),
    unit(
        &["kg", "kilogram", "kilograms", "kilo", "kilos"],
        Kind::Mass,
        1.0,
        "kg",
    ),
    unit(&["t", "tonne", "tonnes"], Kind::Mass, 1000.0, "t"),
    unit(
        &["oz", "ounce", "ounces"],
        Kind::Mass,
        0.028_349_523_125,
        "oz",
    ),
    unit(
        &["lb", "lbs", "pound", "pounds"],
        Kind::Mass,
        0.453_592_37,
        "lb",
    ),
    unit(&["st", "stone", "stones"], Kind::Mass, 6.350_293_18, "st"),
    unit(
        &[
            "ml",
            "milliliter",
            "milliliters",
            "millilitre",
            "millilitres",
        ],
        Kind::Volume,
        0.001,
        "ml",
    ),
    unit(
        &["l", "liter", "liters", "litre", "litres"],
        Kind::Volume,
        1.0,
        "l",
    ),
    unit(
        &["tsp", "teaspoon", "teaspoons"],
        Kind::Volume,
        0.004_928_921_593_75,
        "tsp",
    ),
    unit(
        &["tbsp", "tablespoon", "tablespoons"],
        Kind::Volume,
        0.014_786_764_781_25,
        "tbsp",
    ),
    unit(
        &["floz", "fl oz", "fluid ounce", "fluid ounces"],
        Kind::Volume,
        0.029_573_529_562_5,
        "fl oz",
    ),
    unit(&["cup", "cups"], Kind::Volume, 0.236_588_236_5, "cup"),
    unit(&["pt", "pint", "pints"], Kind::Volume, 0.473_176_473, "pt"),
    unit(
        &["qt", "quart", "quarts"],
        Kind::Volume,
        0.946_352_946,
        "qt",
    ),
    unit(
        &["gal", "gallon", "gallons"],
        Kind::Volume,
        3.785_411_784,
        "gal",
    ),
    unit(&["mm2", "mm²"], Kind::Area, 0.000_001, "mm²"),
    unit(&["cm2", "cm²"], Kind::Area, 0.0001, "cm²"),
    unit(&["m2", "m²", "sqm"], Kind::Area, 1.0, "m²"),
    unit(&["km2", "km²"], Kind::Area, 1_000_000.0, "km²"),
    unit(&["ha", "hectare", "hectares"], Kind::Area, 10_000.0, "ha"),
    unit(&["ft2", "ft²", "sqft"], Kind::Area, 0.092_903_04, "ft²"),
    unit(&["acre", "acres"], Kind::Area, 4_046.856_422_4, "acre"),
    unit(&["mi2", "mi²"], Kind::Area, 2_589_988.110_336, "mi²"),
    unit(
        &["ms", "millisecond", "milliseconds"],
        Kind::Time,
        0.001,
        "ms",
    ),
    unit(
        &["s", "sec", "secs", "second", "seconds"],
        Kind::Time,
        1.0,
        "s",
    ),
    unit(
        &["min", "mins", "minute", "minutes"],
        Kind::Time,
        60.0,
        "min",
    ),
    unit(
        &["h", "hr", "hrs", "hour", "hours"],
        Kind::Time,
        3600.0,
        "h",
    ),
    unit(&["d", "day", "days"], Kind::Time, 86_400.0, "d"),
    unit(&["wk", "week", "weeks"], Kind::Time, 604_800.0, "wk"),
    unit(&["m/s", "mps"], Kind::Speed, 1.0, "m/s"),
    unit(
        &["km/h", "kmh", "kph", "kmph"],
        Kind::Speed,
        1.0 / 3.6,
        "km/h",
    ),
    unit(&["mph", "mi/h"], Kind::Speed, 0.447_04, "mph"),
    unit(
        &["kn", "kt", "knot", "knots"],
        Kind::Speed,
        1852.0 / 3600.0,
        "kn",
    ),
    unit(&["bit", "bits"], Kind::Data, 0.125, "bit"),
    unit(&["b", "byte", "bytes"], Kind::Data, 1.0, "B"),
    unit(&["kb", "kilobyte", "kilobytes"], Kind::Data, 1e3, "kB"),
    unit(&["mb", "megabyte", "megabytes"], Kind::Data, 1e6, "MB"),
    unit(&["gb", "gigabyte", "gigabytes"], Kind::Data, 1e9, "GB"),
    unit(&["tb", "terabyte", "terabytes"], Kind::Data, 1e12, "TB"),
    unit(&["kib", "kibibyte", "kibibytes"], Kind::Data, 1024.0, "KiB"),
    unit(
        &["mib", "mebibyte", "mebibytes"],
        Kind::Data,
        1_048_576.0,
        "MiB",
    ),
    unit(
        &["gib", "gibibyte", "gibibytes"],
        Kind::Data,
        1_073_741_824.0,
        "GiB",
    ),
    unit(
        &["tib", "tebibyte", "tebibytes"],
        Kind::Data,
        1_099_511_627_776.0,
        "TiB",
    ),
    unit(
        &["c", "°c", "celsius", "degc"],
        Kind::Temperature,
        1.0,
        "°C",
    ),
    unit(
        &["f", "°f", "fahrenheit", "degf"],
        Kind::Temperature,
        1.0,
        "°F",
    ),
    unit(&["k", "kelvin"], Kind::Temperature, 1.0, "K"),
];

fn find(name: &str) -> Option<&'static Unit> {
    UNITS.iter().find(|unit| unit.names.contains(&name))
}

/// The answer: what to show, what to put on the clipboard, and what it was worked out from.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversion {
    /// `3.10686 mi`
    pub answer: String,
    /// `5 km to mi`: what was asked, tidied.
    pub detail: String,
}

/// `value` in a temperature unit, in kelvin.
fn to_kelvin(label: &str, value: f64) -> f64 {
    match label {
        "°C" => value + 273.15,
        "°F" => (value - 32.0) * 5.0 / 9.0 + 273.15,
        _ => value,
    }
}

fn from_kelvin(label: &str, kelvin: f64) -> f64 {
    match label {
        "°C" => kelvin - 273.15,
        "°F" => (kelvin - 273.15) * 9.0 / 5.0 + 32.0,
        _ => kelvin,
    }
}

/// The number as one reads it: up to six significant figures, no trailing zeros, no exponent for the sizes people ask about.
pub fn number(value: f64) -> String {
    if value == 0.0 || !value.is_finite() {
        return "0".to_owned();
    }
    let digits = 5 - value.abs().log10().floor() as i32;
    let places = digits.clamp(0, 12) as usize;
    let text = format!("{value:.places$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    };
    if text == "-0" { "0".to_owned() } else { text }
}

/// Splits `5km` into 5 and `km`; the number may have a sign, a point and an exponent, and be followed by a space or not.
fn leading_number(text: &str) -> Option<(f64, &str)> {
    let end = text
        .char_indices()
        .take_while(|(index, c)| {
            c.is_ascii_digit() || *c == '.' || (*index == 0 && (*c == '-' || *c == '+'))
        })
        .map(|(index, c)| index + c.len_utf8())
        .last()?;
    let value: f64 = text[..end].parse().ok()?;
    Some((value, text[end..].trim_start()))
}

/// `1,000` as `1000`: a comma with a digit before it and three after, and no digit after those.
fn drop_thousands(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    chars
        .iter()
        .enumerate()
        .filter(|(at, c)| {
            let grouping = **c == ','
                && *at > 0
                && chars[at - 1].is_ascii_digit()
                && chars.len() >= at + 4
                && chars[at + 1..at + 4].iter().all(char::is_ascii_digit)
                && chars.get(at + 4).is_none_or(|next| !next.is_ascii_digit());
            !grouping
        })
        .map(|(_, c)| *c)
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Token {
    Number(f64),
    Op(char),
    Open,
    Close,
}

/// A sum split into numbers, operators and brackets; nothing if anything else is in it.
fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut out = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            ' ' => {}
            '0'..='9' | '.' => {
                let mut end = at + 1;
                while let Some(&(next_at, next)) = chars.peek() {
                    if !(next.is_ascii_digit() || next == '.') {
                        break;
                    }
                    end = next_at + 1;
                    chars.next();
                }
                out.push(Token::Number(text[at..end].parse().ok()?));
            }
            '+' | '-' | '*' | '/' | '^' => out.push(Token::Op(c)),
            'x' | '×' => out.push(Token::Op('*')),
            '÷' => out.push(Token::Op('/')),
            '(' => out.push(Token::Open),
            ')' => out.push(Token::Close),
            _ => return None,
        }
    }
    Some(out)
}

/// Reads a sum: + and - below * and /, below ^, below a sign and brackets.
struct Sum<'a> {
    tokens: &'a [Token],
    at: usize,
}

impl Sum<'_> {
    fn op(&mut self, ops: &[char]) -> Option<char> {
        match self.tokens.get(self.at) {
            Some(Token::Op(op)) if ops.contains(op) => {
                self.at += 1;
                Some(*op)
            }
            _ => None,
        }
    }

    fn sum(&mut self) -> Option<f64> {
        let mut value = self.product()?;
        while let Some(op) = self.op(&['+', '-']) {
            let next = self.product()?;
            value = if op == '+' {
                value + next
            } else {
                value - next
            };
        }
        Some(value)
    }

    fn product(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        while let Some(op) = self.op(&['*', '/']) {
            let next = self.power()?;
            if op == '/' && next == 0.0 {
                return None;
            }
            value = if op == '*' {
                value * next
            } else {
                value / next
            };
        }
        Some(value)
    }

    fn power(&mut self) -> Option<f64> {
        let base = self.single()?;
        if self.op(&['^']).is_some() {
            return Some(base.powf(self.power()?));
        }
        Some(base)
    }

    fn single(&mut self) -> Option<f64> {
        if let Some(sign) = self.op(&['+', '-']) {
            let value = self.single()?;
            return Some(if sign == '-' { -value } else { value });
        }
        match *self.tokens.get(self.at)? {
            Token::Number(value) => {
                self.at += 1;
                Some(value)
            }
            Token::Open => {
                self.at += 1;
                let value = self.sum()?;
                if self.tokens.get(self.at) != Some(&Token::Close) {
                    return None;
                }
                self.at += 1;
                Some(value)
            }
            _ => None,
        }
    }
}

/// What a sum such as `12*8` or `(2 + 3) × 4` comes to: + - * / ^ and brackets, with `x`, `×` and `÷` too. Nothing for a
/// lone number, a division by nothing, or anything that is not a sum.
pub fn calculate(query: &str) -> Option<Conversion> {
    let typed = query.trim();
    let tokens = tokens(&drop_thousands(typed))?;
    // A sum has an operator after a number or a bracket; `-5` alone is a number.
    if !tokens
        .windows(2)
        .any(|pair| matches!(pair, [Token::Number(_) | Token::Close, Token::Op(_)]))
    {
        return None;
    }
    let mut sum = Sum {
        tokens: &tokens,
        at: 0,
    };
    let value = sum.sum()?;
    if sum.at != tokens.len() || !value.is_finite() {
        return None;
    }
    Some(Conversion {
        answer: number(value),
        detail: format!("{typed} ="),
    })
}

/// What `query` converts to, if it is a conversion.
pub fn convert(query: &str) -> Option<Conversion> {
    let query = drop_thousands(&query.trim().to_lowercase());
    let (value, rest) = leading_number(&query)?;
    let (from, to) = [" in ", " to ", " as ", " into ", "->", "=", "→"]
        .iter()
        .filter_map(|separator| rest.split_once(separator))
        .min_by_key(|(from, _)| from.len())?;
    let (from, to) = (from.trim(), to.trim());
    let (source, target) = (find(from)?, find(to)?);
    if source.kind != target.kind || std::ptr::eq(source, target) {
        return None;
    }
    let result = if source.kind == Kind::Temperature {
        from_kelvin(target.label, to_kelvin(source.label, value))
    } else {
        value * source.size / target.size
    };
    Some(Conversion {
        answer: format!("{} {}", number(result), target.label),
        detail: format!("{} {} to {}", number(value), source.label, target.label),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(query: &str) -> Option<String> {
        convert(query).map(|c| c.answer)
    }

    #[test]
    fn a_thousands_comma_is_read_as_part_of_the_number() {
        assert_eq!(answer("1,000 km to mi").as_deref(), Some("621.371 mi"));
        assert_eq!(answer("1,000,000 g to kg").as_deref(), Some("1000 kg"));
    }

    #[test]
    fn sums_are_worked_out() {
        let sum = |query: &str| calculate(query).map(|c| c.answer);
        assert_eq!(sum("12*8").as_deref(), Some("96"));
        assert_eq!(sum("2 + 3 * 4").as_deref(), Some("14"));
        assert_eq!(sum("(2+3)*4").as_deref(), Some("20"));
        assert_eq!(sum("10 / 4").as_deref(), Some("2.5"));
        assert_eq!(sum("2^10").as_deref(), Some("1024"));
        assert_eq!(sum("-3 + 1").as_deref(), Some("-2"));
        assert_eq!(sum("1,200 x 3").as_deref(), Some("3600"));
        assert_eq!(sum("7 ÷ 2").as_deref(), Some("3.5"));
        // A plain number, a word, half a sum and a division by nothing are not sums.
        assert_eq!(sum("42"), None);
        assert_eq!(sum("-5"), None);
        assert_eq!(sum("c++"), None);
        assert_eq!(sum("12*"), None);
        assert_eq!(sum("1/0"), None);
        assert_eq!(sum("lock"), None);
    }

    #[test]
    fn lengths_masses_and_volumes_convert_by_their_sizes() {
        assert_eq!(answer("5 km in mi").as_deref(), Some("3.10686 mi"));
        assert_eq!(answer("10 miles to km").as_deref(), Some("16.0934 km"));
        assert_eq!(answer("2.5kg to lb").as_deref(), Some("5.51156 lb"));
        assert_eq!(answer("2 cups in ml").as_deref(), Some("473.176 ml"));
        assert_eq!(answer("1 gal to l").as_deref(), Some("3.78541 l"));
        assert_eq!(answer("12 in to cm").as_deref(), Some("30.48 cm"));
    }

    #[test]
    fn temperatures_shift_as_well_as_scale() {
        assert_eq!(answer("100 f to c").as_deref(), Some("37.7778 °C"));
        assert_eq!(answer("0 c in f").as_deref(), Some("32 °F"));
        assert_eq!(answer("0 c to k").as_deref(), Some("273.15 K"));
        assert_eq!(answer("-40 f to c").as_deref(), Some("-40 °C"));
    }

    #[test]
    fn speed_time_and_data_have_their_own_kinds() {
        assert_eq!(answer("60 mph to km/h").as_deref(), Some("96.5606 km/h"));
        assert_eq!(answer("90 min to h").as_deref(), Some("1.5 h"));
        assert_eq!(answer("1 gib to mb").as_deref(), Some("1073.74 MB"));
        assert_eq!(answer("8 bits to bytes").as_deref(), Some("1 B"));
    }

    #[test]
    fn what_is_not_a_conversion_is_nothing() {
        assert_eq!(convert("5 apples in pears"), None);
        // Different kinds.
        assert_eq!(convert("5 kg to km"), None);
        // The same unit says nothing new.
        assert_eq!(convert("5 km to km"), None);
        assert_eq!(convert("km to mi"), None);
        assert_eq!(convert("firefox"), None);
        assert_eq!(convert("5 km"), None);
        assert_eq!(convert(""), None);
    }

    #[test]
    fn inch_is_not_mistaken_for_the_word_in() {
        assert_eq!(answer("5 in in cm").as_deref(), Some("12.7 cm"));
        assert_eq!(answer("5 in to cm").as_deref(), Some("12.7 cm"));
    }

    #[test]
    fn the_detail_says_what_was_worked_from() {
        let conversion = convert("5 km in mi").unwrap();
        assert_eq!(conversion.detail, "5 km to mi");
    }

    #[test]
    fn numbers_read_with_six_figures_and_no_trailing_zeros() {
        assert_eq!(number(0.0), "0");
        assert_eq!(number(1.5), "1.5");
        assert_eq!(number(1234.5678), "1234.57");
        assert_eq!(number(0.000_123_456_7), "0.000123457");
        assert_eq!(number(-0.000_000_000_000_1), "0");
        assert_eq!(number(123_456_789.0), "123456789");
    }
}
