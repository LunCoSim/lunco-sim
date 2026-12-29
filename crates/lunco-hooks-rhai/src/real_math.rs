//! Rhai's elementary functions with the same bits on every platform.
//!
//! Rhai's own ones call the C library of the machine, whose last digit differs
//! between versions and platforms, and a script's result can steer the
//! simulation. Functions registered on the engine take precedence over Rhai's
//! packages, so these replace them under the same names.

use rhai::Engine;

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
}

#[cfg(test)]
mod tests {
    /// Every name must resolve to the portable function, not to the one in
    /// Rhai's math package. Over this many inputs the two disagree in some
    /// last digit for each function that a C library rounds its own way.
    #[test]
    fn scripts_get_the_portable_functions() {
        let mut engine = rhai::Engine::new();
        super::register_real_functions(&mut engine);
        let unary: &[(&str, fn(f64) -> f64)] = &[
            ("sin", libm::sin),
            ("cos", libm::cos),
            ("tan", libm::tan),
            ("asin", libm::asin),
            ("acos", libm::acos),
            ("atan", libm::atan),
            ("sinh", libm::sinh),
            ("cosh", libm::cosh),
            ("tanh", libm::tanh),
            ("asinh", libm::asinh),
            ("atanh", libm::atanh),
            ("exp", libm::exp),
            ("ln", libm::log),
            ("log", libm::log10),
        ];
        for (name, function) in unary {
            let ast = engine.compile(format!("fn f(x) {{ {name}(x) }}")).unwrap();
            for step in 1..500 {
                let x = f64::from(step) / 501.0;
                let value: f64 = engine
                    .call_fn(&mut rhai::Scope::new(), &ast, "f", (x,))
                    .unwrap();
                assert_eq!(value.to_bits(), function(x).to_bits(), "{name}({x})");
            }
        }
        for (script, expected) in [
            ("atan(0.3, -1.7)", libm::atan2(0.3, -1.7)),
            ("hypot(0.3, -1.7)", libm::hypot(0.3, -1.7)),
            ("log(9.3, 2.0)", libm::log(9.3) / libm::log(2.0)),
            ("acosh(9.3)", libm::acosh(9.3)),
        ] {
            let value: f64 = engine.eval(script).unwrap();
            assert_eq!(value.to_bits(), expected.to_bits(), "{script}");
        }
    }
}
