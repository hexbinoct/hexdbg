//! `System.Decimal`, reimplemented, because Rust has no primitive for it and `10.5m`
//! routed through an `f64` is no longer the number that was written.
//!
//! **This is the one place in the evaluator that reimplements corelib**, and it is worth
//! being explicit about why that is allowed here when `EVALUATOR.md` §3 forbids it
//! elsewhere. Everywhere else, a value the debuggee computed is read out of the debuggee
//! and a method the debuggee defines is *interpreted*, never re-modelled. Decimal
//! arithmetic cannot be: `1m + 1m` in a watch window has no debuggee value to read, and
//! interpreting `System.Decimal.op_Addition` means interpreting an intrinsic whose body
//! is `[MethodImpl(InternalCall)]` on some runtimes. So the number is built here — and
//! then checked, digit for digit including its trailing zeros, against Roslyn's own
//! folding of 90-odd decimal expressions in `tests/corpus/primitives.txt`.
//!
//! The representation is .NET's (ECMA-335 and `System.Decimal`): a 96-bit unsigned
//! mantissa, a scale of 0..=28, and a sign, denoting `(-1)^sign * mantissa / 10^scale`.
//! **Scale is part of the value, not of its formatting**: `1.0m + 2.00m` is `3.00`, and an
//! implementation that normalised trailing zeros away would be wrong in the one place
//! decimal exists to be right.

use std::cmp::Ordering;
use std::fmt;

/// 2^96. The mantissa is strictly below this.
const MANTISSA_LIMIT: u128 = 1u128 << 96;
/// .NET's maximum scale. `0.0000000000000000000000000001m` is the smallest positive value.
pub const MAX_SCALE: u8 = 28;

/// The powers of ten a 96-bit mantissa can hold, so scaling never needs a checked `pow`.
const POW10: [u128; 29] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
    10_000_000_000_000_000_000,
    100_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000,
    100_000_000_000_000_000_000_000_000,
    1_000_000_000_000_000_000_000_000_000,
    10_000_000_000_000_000_000_000_000_000,
];

/// The failure modes decimal arithmetic has, kept apart because C# reports them
/// differently: one is a compile-time error on a constant and a runtime exception
/// otherwise, the other is always an exception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecimalError {
    /// The value is outside decimal's range. `System.OverflowException`.
    Overflow,
    /// `System.DivideByZeroException`.
    DivideByZero,
    /// The literal is not a decimal at all.
    Malformed,
}

impl fmt::Display for DecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecimalError::Overflow => f.write_str("Value was either too large or too small for a Decimal"),
            DecimalError::DivideByZero => f.write_str("Attempted to divide by zero"),
            DecimalError::Malformed => f.write_str("is not a valid decimal"),
        }
    }
}

type DResult<T> = Result<T, DecimalError>;

#[derive(Debug, Clone, Copy)]
pub struct Decimal {
    /// Strictly below 2^96.
    mantissa: u128,
    /// 0..=28.
    scale: u8,
    /// .NET keeps a sign bit independent of the mantissa, so a negative zero is
    /// representable. It compares equal to positive zero and formats without the sign,
    /// which is what `-0m` in the corpus is there to pin.
    negative: bool,
}

impl Decimal {
    pub const ZERO: Decimal = Decimal { mantissa: 0, scale: 0, negative: false };
    pub const ONE: Decimal = Decimal { mantissa: 1, scale: 0, negative: false };

    /// The largest decimal, 2^96 - 1: `79228162514264337593543950335m`.
    pub const MAX: Decimal = Decimal { mantissa: MANTISSA_LIMIT - 1, scale: 0, negative: false };
    pub const MIN: Decimal = Decimal { mantissa: MANTISSA_LIMIT - 1, scale: 0, negative: true };

    pub fn scale(self) -> u8 {
        self.scale
    }

    pub fn is_zero(self) -> bool {
        self.mantissa == 0
    }

    pub fn is_negative(self) -> bool {
        self.negative && self.mantissa != 0
    }

    /// Build from parts, rounding the mantissa down to fit if it must. The only caller
    /// that can produce an out-of-range mantissa is arithmetic, and it wants the rounding.
    fn build(mantissa: U256, scale: i32, negative: bool) -> DResult<Decimal> {
        let mut mantissa = mantissa;
        let mut scale = scale;

        // A scale above 28 is representable only by throwing away digits; below 0, only by
        // adding them. Both are exact operations on the *value* in one direction and a
        // rounding in the other, so they are done before the 96-bit check.
        while scale > MAX_SCALE as i32 {
            let drop = ((scale - MAX_SCALE as i32) as usize).min(POW10.len() - 1);
            mantissa = mantissa.div_round(POW10[drop]);
            scale -= drop as i32;
        }
        while scale < 0 {
            let add = ((-scale) as usize).min(POW10.len() - 1);
            mantissa = mantissa.mul_u128(POW10[add]).map_err(|_| DecimalError::Overflow)?;
            scale += add as i32;
        }
        // Now shed scale until the mantissa fits, which is exactly what .NET does: a sum
        // that needs more than 96 bits keeps its magnitude and loses its least significant
        // digits, rather than failing.
        while mantissa.cmp_u128(MANTISSA_LIMIT) != Ordering::Less {
            if scale == 0 {
                return Err(DecimalError::Overflow);
            }
            mantissa = mantissa.div_round(10);
            scale -= 1;
        }
        Ok(Decimal { mantissa: mantissa.low_u128(), scale: scale as u8, negative })
    }

    /// A decimal from the three fields `System.Decimal` stores: `_flags` (the scale in
    /// bits 16..24 and the sign in bit 31), `_hi32` and `_lo64`. This is the layout the
    /// debuggee has, and it is how a `decimal` on the interpreter's stack -- a struct copy
    /// -- becomes a value the arithmetic here can work on.
    pub fn from_bits(flags: u32, hi32: u32, lo64: u64) -> Decimal {
        let mantissa = (u128::from(hi32) << 64) | u128::from(lo64);
        let scale = ((flags >> 16) & 0xFF) as u8;
        Decimal { mantissa: mantissa.min(MANTISSA_LIMIT - 1), scale: scale.min(MAX_SCALE), negative: flags & 0x8000_0000 != 0 }
    }

    /// The inverse of [`Decimal::from_bits`]: `(_flags, _hi32, _lo64)`.
    pub fn to_bits(self) -> (u32, u32, u64) {
        let flags = (u32::from(self.scale) << 16) | if self.negative { 0x8000_0000 } else { 0 };
        ((flags), (self.mantissa >> 64) as u32, self.mantissa as u64)
    }

    pub fn from_i128(v: i128) -> DResult<Decimal> {
        let negative = v < 0;
        let magnitude = v.unsigned_abs();
        if magnitude >= MANTISSA_LIMIT {
            return Err(DecimalError::Overflow);
        }
        Ok(Decimal { mantissa: magnitude, scale: 0, negative })
    }

    pub fn from_u128(v: u128) -> DResult<Decimal> {
        if v >= MANTISSA_LIMIT {
            return Err(DecimalError::Overflow);
        }
        Ok(Decimal { mantissa: v, scale: 0, negative: false })
    }

    /// `(decimal)someDouble`. .NET rounds to **15 significant digits**, which is why
    /// `(decimal)0.1` is `0.1` and not the 0.1000000000000000055511151231257827 that the
    /// double actually holds. Reproducing that rule rather than the bits is the whole
    /// point: a debugger that showed the long form here would disagree with every other
    /// C# tool about what the cast means.
    pub fn from_f64(v: f64) -> DResult<Decimal> {
        if !v.is_finite() {
            return Err(DecimalError::Overflow);
        }
        if v == 0.0 {
            return Ok(Decimal::ZERO);
        }
        let negative = v < 0.0;
        let magnitude = v.abs();
        if magnitude >= 7.922_816_251_426_434e28 {
            return Err(DecimalError::Overflow);
        }
        // 15 significant digits, formatted and re-read: `{:.*e}` gives exactly the rounding
        // .NET specifies, and going back through the text keeps the decimal exact rather
        // than re-introducing binary error.
        let text = format!("{magnitude:.14e}");
        let mut parsed = parse_scientific(&text)?.trim_trailing_zeros();
        parsed.negative = negative;
        Ok(parsed)
    }

    pub fn from_f32(v: f32) -> DResult<Decimal> {
        if !v.is_finite() {
            return Err(DecimalError::Overflow);
        }
        if v == 0.0 {
            return Ok(Decimal::ZERO);
        }
        // float converts through **7** significant digits, not 15: `(decimal)0.1f` is 0.1.
        let negative = v < 0.0;
        let text = format!("{:.6e}", v.abs());
        let mut parsed = parse_scientific(&text)?.trim_trailing_zeros();
        parsed.negative = negative;
        Ok(parsed)
    }

    pub fn to_f64(self) -> f64 {
        let magnitude = self.mantissa as f64 / POW10[self.scale as usize] as f64;
        if self.negative {
            -magnitude
        } else {
            magnitude
        }
    }

    /// Truncates toward zero, as every `(long)someDecimal` in C# does. `None` when the
    /// integer part does not fit in an i128, which no decimal's does not — kept as an
    /// option so the caller's range check reads the same for every target type.
    pub fn trunc_to_i128(self) -> Option<i128> {
        let magnitude = self.mantissa / POW10[self.scale as usize];
        let signed = i128::try_from(magnitude).ok()?;
        Some(if self.negative { -signed } else { signed })
    }

    /// Drop trailing zeros the *representation* has and the value does not.
    ///
    /// Only the float conversions use this, and they have to: rounding a double to 15
    /// significant digits produces `3.900000000000000`, where .NET's own `(decimal)3.9d`
    /// is `3.9`. Arithmetic must never call it — there `1.0m + 2.00m` is `3.00`, and the
    /// trailing zeros are the answer rather than noise.
    fn trim_trailing_zeros(self) -> Decimal {
        let mut result = self;
        while result.scale > 0 && result.mantissa % 10 == 0 {
            result.mantissa /= 10;
            result.scale -= 1;
        }
        if result.mantissa == 0 {
            result.scale = 0;
        }
        result
    }

    pub fn negate(self) -> Decimal {
        Decimal { negative: !self.negative, ..self }
    }

    pub fn abs(self) -> Decimal {
        Decimal { negative: false, ..self }
    }

    pub fn add(self, other: Decimal) -> DResult<Decimal> {
        self.add_signed(other, false)
    }

    pub fn subtract(self, other: Decimal) -> DResult<Decimal> {
        self.add_signed(other, true)
    }

    fn add_signed(self, other: Decimal, flip: bool) -> DResult<Decimal> {
        let other_negative = other.negative != flip;
        let scale = self.scale.max(other.scale);
        let left = U256::from(self.mantissa).mul_u128(POW10[(scale - self.scale) as usize])
            .map_err(|_| DecimalError::Overflow)?;
        let right = U256::from(other.mantissa).mul_u128(POW10[(scale - other.scale) as usize])
            .map_err(|_| DecimalError::Overflow)?;

        let (magnitude, negative) = if self.negative == other_negative {
            (left.add(right).map_err(|_| DecimalError::Overflow)?, self.negative)
        } else {
            match left.cmp(&right) {
                Ordering::Less => (right.sub(left), other_negative),
                // `1m - 1m` is +0, and so is `-1m + 1m`: a difference that cancels loses
                // the sign, which is not the same rule as `-0m` keeping it.
                Ordering::Equal => (U256::ZERO, false),
                Ordering::Greater => (left.sub(right), self.negative),
            }
        };
        Decimal::build(magnitude, scale as i32, negative)
    }

    pub fn multiply(self, other: Decimal) -> DResult<Decimal> {
        let magnitude = U256::mul(self.mantissa, other.mantissa);
        let negative = self.negative != other.negative;
        Decimal::build(magnitude, self.scale as i32 + other.scale as i32, negative)
    }

    /// Long division, one decimal digit at a time, to the most digits the mantissa can
    /// hold and no more than 28 — then rounded half away from zero on the remainder, which
    /// is what makes `2m / 3m` end `...667` rather than `...666`.
    pub fn divide(self, other: Decimal) -> DResult<Decimal> {
        if other.is_zero() {
            return Err(DecimalError::DivideByZero);
        }
        if self.is_zero() {
            return Ok(Decimal { mantissa: 0, scale: 0, negative: self.negative != other.negative });
        }

        let negative = self.negative != other.negative;
        let divisor = other.mantissa;

        // Line the two up so the quotient's scale starts at zero or above: multiplying the
        // numerator by 10^(sb-sa) is exact, and 2^96 * 10^28 is comfortably inside 256 bits.
        let (numerator, mut scale) = if other.scale > self.scale {
            let shift = (other.scale - self.scale) as usize;
            (U256::from(self.mantissa).mul_u128(POW10[shift]).map_err(|_| DecimalError::Overflow)?, 0i32)
        } else {
            (U256::from(self.mantissa), (self.scale - other.scale) as i32)
        };

        let (quotient, mut remainder) = numerator.divmod_u128(divisor);
        // The integer part may not fit; `build` sheds scale for it, and if there is no
        // scale to shed the value genuinely does not exist as a decimal.
        if quotient.cmp_u128(MANTISSA_LIMIT) != Ordering::Less {
            return Decimal::build(quotient, scale, negative);
        }
        let mut mantissa = quotient.low_u128();

        // Each round appends one more digit of the quotient while there is room for it.
        while remainder != 0 && scale < MAX_SCALE as i32 && mantissa < MANTISSA_LIMIT / 10 {
            let scaled = remainder * 10;
            mantissa = mantissa * 10 + scaled / divisor;
            remainder = scaled % divisor;
            scale += 1;
        }

        // Half away from zero, decided on the exact remainder rather than on one more
        // digit of it: `remainder * 2 >= divisor` is the tie-or-above test, and doubling a
        // value already below 2^96 cannot overflow a u128.
        if remainder != 0 && remainder * 2 >= divisor {
            mantissa += 1;
        }
        Decimal::build(U256::from(mantissa), scale, negative)
    }

    /// `a % b` in C#: the sign follows the *dividend*, and the result keeps the wider of
    /// the two scales.
    pub fn remainder(self, other: Decimal) -> DResult<Decimal> {
        if other.is_zero() {
            return Err(DecimalError::DivideByZero);
        }
        let scale = self.scale.max(other.scale);
        let left = U256::from(self.mantissa).mul_u128(POW10[(scale - self.scale) as usize])
            .map_err(|_| DecimalError::Overflow)?;
        let right = U256::from(other.mantissa).mul_u128(POW10[(scale - other.scale) as usize])
            .map_err(|_| DecimalError::Overflow)?;
        let (_, remainder) = left.divmod_u256(&right);
        Decimal::build(remainder, scale as i32, self.negative)
    }

    /// Ordering, which has to compare *values* and so cannot compare mantissas: `1m` and
    /// `1.00m` are equal with different mantissas and different scales.
    pub fn compare(self, other: Decimal) -> Ordering {
        let left_zero = self.is_zero();
        let right_zero = other.is_zero();
        if left_zero && right_zero {
            return Ordering::Equal;
        }
        match (self.is_negative(), other.is_negative()) {
            (true, false) => return Ordering::Less,
            (false, true) => return Ordering::Greater,
            _ => {}
        }
        let scale = self.scale.max(other.scale);
        // Both sides fit: a 96-bit mantissa times at most 10^28 is under 256 bits.
        let left = U256::from(self.mantissa).mul_u128(POW10[(scale - self.scale) as usize]).unwrap_or(U256::MAX);
        let right = U256::from(other.mantissa).mul_u128(POW10[(scale - other.scale) as usize]).unwrap_or(U256::MAX);
        let magnitude = left.cmp(&right);
        if self.is_negative() {
            magnitude.reverse()
        } else {
            magnitude
        }
    }

    /// Parse a C# decimal literal's text, without its `m` suffix: digits, an optional
    /// point, an optional exponent. The text is what the lexer kept, deliberately, rather
    /// than a number it had already lost precision converting.
    pub fn parse(text: &str) -> DResult<Decimal> {
        parse_scientific(text)
    }
}

/// `digits[.digits][eE[+-]digits]`, which covers both a literal as written and the
/// `{:e}` form [`Decimal::from_f64`] routes through.
fn parse_scientific(text: &str) -> DResult<Decimal> {
    let text = text.trim();
    let (negative, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };

    let (mantissa_text, exponent) = match body.find(['e', 'E']) {
        Some(at) => {
            let exp = body[at + 1..].parse::<i32>().map_err(|_| DecimalError::Malformed)?;
            (&body[..at], exp)
        }
        None => (body, 0),
    };

    let (integer_part, fraction_part) = match mantissa_text.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa_text, ""),
    };
    if integer_part.is_empty() && fraction_part.is_empty() {
        return Err(DecimalError::Malformed);
    }
    if !integer_part.bytes().all(|b| b.is_ascii_digit()) || !fraction_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(DecimalError::Malformed);
    }

    // Accumulate every digit written, then let `build` decide what survives the scale.
    // Accumulating into a U256 rather than a u128 matters for a literal with more digits
    // than a mantissa can hold: those round, they do not overflow.
    let mut magnitude = U256::ZERO;
    for byte in integer_part.bytes().chain(fraction_part.bytes()) {
        magnitude = magnitude
            .mul_u128(10)
            .map_err(|_| DecimalError::Overflow)?
            .add(U256::from(u128::from(byte - b'0')))
            .map_err(|_| DecimalError::Overflow)?;
    }
    let scale = fraction_part.len() as i32 - exponent;
    Decimal::build(magnitude, scale, negative)
}

impl fmt::Display for Decimal {
    /// The invariant-culture rendering, trailing zeros and all. `-0m` prints as `0`:
    /// .NET's own `ToString` drops the sign when the mantissa is zero, and the corpus asks.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = self.mantissa.to_string();
        let scale = self.scale as usize;
        let body = if scale == 0 {
            digits
        } else {
            let padded = if digits.len() <= scale {
                format!("{}{}", "0".repeat(scale - digits.len() + 1), digits)
            } else {
                digits
            };
            let split = padded.len() - scale;
            format!("{}.{}", &padded[..split], &padded[split..])
        };
        if self.is_negative() {
            write!(f, "-{body}")
        } else {
            f.write_str(&body)
        }
    }
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Decimal) -> bool {
        self.compare(*other) == Ordering::Equal
    }
}

impl Eq for Decimal {}

// ---------------------------------------------------------------------------------------
// A 256-bit unsigned integer, which is the width decimal arithmetic needs in the middle
// even though it never needs it at the ends: a 96-bit mantissa scaled by 10^28 is 189
// bits, and a product of two mantissas is 192. Four u64 limbs, little-endian, with only
// the handful of operations the arithmetic above actually performs — division is
// shift-and-subtract because the divisor is always under 2^96 and clarity beats speed in
// a routine that runs once per watch expression.
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct U256([u64; 4]);

impl U256 {
    const ZERO: U256 = U256([0; 4]);
    const MAX: U256 = U256([u64::MAX; 4]);

    fn from(v: u128) -> U256 {
        U256([v as u64, (v >> 64) as u64, 0, 0])
    }

    fn is_zero(&self) -> bool {
        self.0 == [0; 4]
    }

    /// The low 128 bits. Callers check the high half first; this is not a truncation they
    /// are unaware of.
    fn low_u128(&self) -> u128 {
        u128::from(self.0[0]) | (u128::from(self.0[1]) << 64)
    }

    fn cmp_u128(&self, other: u128) -> Ordering {
        if self.0[2] != 0 || self.0[3] != 0 {
            return Ordering::Greater;
        }
        self.low_u128().cmp(&other)
    }

    fn mul(a: u128, b: u128) -> U256 {
        // Split into 64-bit halves so every partial product fits a u128.
        let (a_lo, a_hi) = (a as u64 as u128, a >> 64);
        let (b_lo, b_hi) = (b as u64 as u128, b >> 64);
        let low = U256::from(a_lo * b_lo);
        let mid1 = U256::from(a_lo * b_hi).shift_left_64();
        let mid2 = U256::from(a_hi * b_lo).shift_left_64();
        let high = U256::from(a_hi * b_hi).shift_left_64().shift_left_64();
        // Every sum here is bounded by (2^128-1)^2 < 2^256, so none can carry out.
        low.add(mid1).and_then(|s| s.add(mid2)).and_then(|s| s.add(high)).unwrap_or(U256::MAX)
    }

    fn shift_left_64(self) -> U256 {
        U256([0, self.0[0], self.0[1], self.0[2]])
    }

    fn mul_u128(self, by: u128) -> Result<U256, ()> {
        if by == 1 || self.is_zero() {
            return Ok(self);
        }
        // Only the low 128 bits can be multiplied exactly by another 128-bit value inside
        // 256 bits; anything above that would need a wider result than this type has.
        if self.0[2] != 0 || self.0[3] != 0 {
            let low = U256::mul(self.low_u128(), by);
            let high = U256::mul(u128::from(self.0[2]) | (u128::from(self.0[3]) << 64), by);
            if high.0[2] != 0 || high.0[3] != 0 {
                return Err(());
            }
            return low.add(high.shift_left_64().shift_left_64());
        }
        Ok(U256::mul(self.low_u128(), by))
    }

    fn add(self, other: U256) -> Result<U256, ()> {
        let mut out = [0u64; 4];
        let mut carry = 0u64;
        for i in 0..4 {
            let (sum, c1) = self.0[i].overflowing_add(other.0[i]);
            let (sum, c2) = sum.overflowing_add(carry);
            out[i] = sum;
            carry = u64::from(c1) + u64::from(c2);
        }
        if carry != 0 {
            return Err(());
        }
        Ok(U256(out))
    }

    /// Only called where the caller has already established `self >= other`.
    fn sub(self, other: U256) -> U256 {
        let mut out = [0u64; 4];
        let mut borrow = 0u64;
        for i in 0..4 {
            let (diff, b1) = self.0[i].overflowing_sub(other.0[i]);
            let (diff, b2) = diff.overflowing_sub(borrow);
            out[i] = diff;
            borrow = u64::from(b1) + u64::from(b2);
        }
        U256(out)
    }

    fn cmp(&self, other: &U256) -> Ordering {
        for i in (0..4).rev() {
            match self.0[i].cmp(&other.0[i]) {
                Ordering::Equal => continue,
                non_equal => return non_equal,
            }
        }
        Ordering::Equal
    }

    fn bit(&self, index: usize) -> bool {
        self.0[index / 64] >> (index % 64) & 1 == 1
    }

    fn set_bit(&mut self, index: usize) {
        self.0[index / 64] |= 1u64 << (index % 64);
    }

    /// Shift-and-subtract division by a divisor below 2^96, so the running remainder
    /// stays below 2^97 and fits a u128 with room for the shift.
    fn divmod_u128(&self, divisor: u128) -> (U256, u128) {
        debug_assert!(divisor < MANTISSA_LIMIT, "divisor must be under 2^96");
        let mut quotient = U256::ZERO;
        let mut remainder: u128 = 0;
        for i in (0..256).rev() {
            remainder = (remainder << 1) | u128::from(self.bit(i));
            if remainder >= divisor {
                remainder -= divisor;
                quotient.set_bit(i);
            }
        }
        (quotient, remainder)
    }

    /// The same, for a divisor that may itself be wide — used only by `remainder`, where
    /// both operands have already been scaled up.
    fn divmod_u256(&self, divisor: &U256) -> (U256, U256) {
        let mut quotient = U256::ZERO;
        let mut remainder = U256::ZERO;
        if divisor.is_zero() {
            return (quotient, *self);
        }
        for i in (0..256).rev() {
            remainder = remainder.shift_left_1();
            if self.bit(i) {
                remainder.set_bit(0);
            }
            if remainder.cmp(divisor) != Ordering::Less {
                remainder = remainder.sub(*divisor);
                quotient.set_bit(i);
            }
        }
        (quotient, remainder)
    }

    fn shift_left_1(self) -> U256 {
        let mut out = [0u64; 4];
        let mut carry = 0u64;
        for i in 0..4 {
            out[i] = (self.0[i] << 1) | carry;
            carry = self.0[i] >> 63;
        }
        U256(out)
    }

    /// Divide by a small power of ten, rounding half away from zero — the rounding .NET
    /// applies whenever a result has more digits than a mantissa can carry.
    fn div_round(self, by: u128) -> U256 {
        let (quotient, remainder) = self.divmod_u128(by);
        if remainder != 0 && remainder * 2 >= by {
            quotient.add(U256::from(1)).unwrap_or(quotient)
        } else {
            quotient
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(text: &str) -> Decimal {
        Decimal::parse(text).expect(text)
    }

    /// The property that separates a decimal from a scaled integer: what it prints is what
    /// it is, trailing zeros included. Everything else in this file is checked against
    /// Roslyn over the corpus; these are the few that are worth reading in place.
    #[test]
    fn scale_survives_arithmetic_because_it_is_part_of_the_value() {
        assert_eq!(d("1.0").add(d("2.00")).unwrap().to_string(), "3.00");
        assert_eq!(d("1").add(d("1")).unwrap().to_string(), "2");
        assert_eq!(d("1.000").multiply(d("1.000")).unwrap().to_string(), "1.000000");
        // and equality ignores it, which is the other half of the same rule
        assert_eq!(d("1"), d("1.00"));
        assert_eq!(d("1").compare(d("1.00")), Ordering::Equal);
    }

    #[test]
    fn division_rounds_half_away_from_zero_at_the_last_digit_it_can_hold() {
        assert_eq!(d("1").divide(d("3")).unwrap().to_string(), "0.3333333333333333333333333333");
        assert_eq!(d("2").divide(d("3")).unwrap().to_string(), "0.6666666666666666666666666667");
        assert_eq!(d("1").divide(d("3")).unwrap().multiply(d("3")).unwrap().to_string(), "0.9999999999999999999999999999");
    }

    #[test]
    fn the_extremes_round_trip_through_text() {
        assert_eq!(Decimal::MAX.to_string(), "79228162514264337593543950335");
        assert_eq!(d("0.0000000000000000000000000001").to_string(), "0.0000000000000000000000000001");
        assert_eq!(Decimal::MAX.add(Decimal::ONE), Err(DecimalError::Overflow));
        assert_eq!(Decimal::ONE.divide(Decimal::ZERO), Err(DecimalError::DivideByZero));
    }

    /// A negative zero exists, compares equal to zero, and does not print its sign — three
    /// separate decisions, each of which .NET makes this way.
    #[test]
    fn negative_zero_is_representable_and_prints_unsigned() {
        let negative_zero = d("0").negate();
        assert_eq!(negative_zero.to_string(), "0");
        assert_eq!(negative_zero, Decimal::ZERO);
        assert!(!negative_zero.is_negative());
    }

    #[test]
    fn a_remainder_takes_the_sign_of_the_dividend() {
        assert_eq!(d("5").remainder(d("3")).unwrap().to_string(), "2");
        assert_eq!(d("5").negate().remainder(d("3")).unwrap().to_string(), "-2");
        assert_eq!(d("5").remainder(d("3").negate()).unwrap().to_string(), "2");
        assert_eq!(d("2.5").remainder(d("1")).unwrap().to_string(), "0.5");
    }

    /// A double converts through 15 significant digits and a float through 7, which is why
    /// neither shows the binary tail the value really has.
    #[test]
    fn a_float_converts_through_its_significant_digits_not_its_bits() {
        assert_eq!(Decimal::from_f64(0.1).unwrap().to_string(), "0.1");
        assert_eq!(Decimal::from_f32(0.1f32).unwrap().to_string(), "0.1");
        assert_eq!(Decimal::from_f64(1.0 / 3.0).unwrap().to_string(), "0.333333333333333");
    }

    #[test]
    fn u256_multiplies_and_divides_at_the_widths_decimal_needs() {
        let big = U256::mul(MANTISSA_LIMIT - 1, MANTISSA_LIMIT - 1);
        let (quotient, remainder) = big.divmod_u128(MANTISSA_LIMIT - 1);
        assert_eq!(remainder, 0);
        assert_eq!(quotient.low_u128(), MANTISSA_LIMIT - 1);
        assert!(quotient.0[2] == 0 && quotient.0[3] == 0);
    }
}
