//! Pre-request and post-response scripting support.
//!
//! Engine-neutral types and discovery live here unconditionally so `posterman-core`
//! builds and tests its data model without a C toolchain. The QuickJS runtime backend
//! is gated behind `#[cfg(feature = "scripting")]`.

#[cfg(feature = "scripting")]
pub fn eval_smoke_i32(source: &str) -> anyhow::Result<i32> {
    let runtime = rquickjs::Runtime::new().map_err(|err| anyhow::anyhow!("{err}"))?;
    let context = rquickjs::Context::full(&runtime).map_err(|err| anyhow::anyhow!("{err}"))?;
    context.with(|ctx| ctx.eval(source).map_err(|err| anyhow::anyhow!("{err}")))
}

#[cfg(all(test, feature = "scripting"))]
mod tests {
    use super::*;

    #[test]
    fn quickjs_runtime_evaluates_basic_expression() {
        assert_eq!(eval_smoke_i32("1 + 1").expect("eval 1 + 1"), 2);
    }
}
