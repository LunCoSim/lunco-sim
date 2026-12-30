//! Rhai's elementary functions with the same bits on every computer.
//!
//! Rhai's own ones call the C library of the computer, whose last digit differs
//! between versions and platforms, and a script's result can steer the
//! simulation. Functions registered on the engine take precedence over Rhai's
//! packages, so these replace them under the same names.
//!
//! `pow(x, y)` replaces the operators `**` and `**=`, which Rhai calculates
//! itself, without looking for a registered function.

use rhai::{Engine, EvalAltResult, INT, Position};

pub(super) fn register_real_functions(engine: &mut Engine) {
    macro_rules! unary {
        ($($name:literal => $function:ident),* $(,)?) => {$(
            engine.register_fn($name, |x: f64| libm::$function(x));
        )*};
    }
    unary!(
        "sin" => sin, "cos" => cos, "tan" => tan,
        "asin" => asin, "acos" => acos, "atan" => atan,
        "sinh" => sinh, "cosh" => cosh, "tanh" => tanh,
        "asinh" => asinh, "acosh" => acosh, "atanh" => atanh,
        "exp" => exp, "ln" => log, "log" => log10,
    );
    engine.register_fn("atan", |y: f64, x: f64| libm::atan2(y, x));
    engine.register_fn("hypot", |x: f64, y: f64| libm::hypot(x, y));
    engine.register_fn("log", |x: f64, base: f64| libm::log(x) / libm::log(base));
    engine.register_fn("pow", |x: f64, y: f64| libm::pow(x, y));
    engine.register_fn("pow", |x: f64, y: INT| libm::pow(x, y as f64));
    engine.register_fn("pow", |x: INT, y: f64| libm::pow(x as f64, y));
    engine.register_fn("pow", integer_power);
}

/// An integer to an integer power is an integer, so a negative exponent and a
/// result that does not fit are errors.
fn integer_power(base: INT, exponent: INT) -> Result<INT, Box<EvalAltResult>> {
    let refuse = |reason: &str| -> Box<EvalAltResult> {
        EvalAltResult::ErrorArithmetic(format!("pow({base}, {exponent}): {reason}"), Position::NONE)
            .into()
    };
    if exponent < 0 {
        return Err(refuse(
            "an integer has no negative integer power; use a decimal number",
        ));
    }
    u32::try_from(exponent)
        .ok()
        .and_then(|exponent| base.checked_pow(exponent))
        .ok_or_else(|| refuse("the result is too large for an integer"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        let mut engine = Engine::new();
        register_real_functions(&mut engine);
        engine
    }

    /// Every name must resolve to the portable function, not to the one in
    /// Rhai's math package. Over this many inputs the two disagree in some
    /// last digit for each function that a C library rounds its own way.
    #[test]
    fn scripts_get_the_portable_functions() {
        let engine = engine();
        let functions: &[(&str, fn(f64) -> f64)] = &[
            ("sin(x)", libm::sin),
            ("cos(x)", libm::cos),
            ("tan(x)", libm::tan),
            ("asin(x)", libm::asin),
            ("acos(x)", libm::acos),
            ("atan(x)", libm::atan),
            ("sinh(x)", libm::sinh),
            ("cosh(x)", libm::cosh),
            ("tanh(x)", libm::tanh),
            ("asinh(x)", libm::asinh),
            ("acosh(x + 1.0)", |x| libm::acosh(x + 1.0)),
            ("atanh(x)", libm::atanh),
            ("exp(x)", libm::exp),
            ("ln(x)", libm::log),
            ("log(x)", libm::log10),
            ("log(x, 3.0)", |x| libm::log(x) / libm::log(3.0)),
            ("atan(x, -1.7)", |x| libm::atan2(x, -1.7)),
            ("hypot(x, -1.7)", |x| libm::hypot(x, -1.7)),
            ("pow(x, 0.7)", |x| libm::pow(x, 0.7)),
            ("x.pow(-3)", |x| libm::pow(x, -3.0)),
            ("pow(3, x)", |x| libm::pow(3.0, x)),
        ];
        for (call, function) in functions {
            let ast = engine.compile(format!("fn f(x) {{ {call} }}")).unwrap();
            for step in 1..500 {
                let x = f64::from(step) / 501.0;
                let value: f64 = engine
                    .call_fn(&mut rhai::Scope::new(), &ast, "f", (x,))
                    .unwrap();
                assert_eq!(value.to_bits(), function(x).to_bits(), "{call}, x = {x}");
            }
        }
    }

    #[test]
    fn an_integer_power_is_exact_or_an_error() {
        let engine = engine();
        assert_eq!(engine.eval::<INT>("pow(2, pow(3, 2))").unwrap(), 512);
        assert_eq!(engine.eval::<INT>("pow(-3, 3)").unwrap(), -27);
        assert_eq!(engine.eval::<INT>("pow(0, 0)").unwrap(), 1);
        for (script, reason) in [
            ("pow(10, 30)", "too large"),
            ("pow(2, 5000000000)", "too large"),
            ("pow(2, -1)", "negative"),
        ] {
            let error = engine.eval::<INT>(script).unwrap_err().to_string();
            assert!(error.contains(reason), "{script}: {error}");
        }
    }
}
