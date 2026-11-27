use std::rc::Rc;

use crate::runtime::engine::{JsEngine, WasmEngine};
use crate::runtime::inline::{InlineCodemodeSandbox, InlineCodemodeSandboxOptions};
use crate::runtime::remote::{
    serve_codemode_remote, CodemodeRemoteRequest, CodemodeServeOptions,
};
use crate::runtime::vm::{QuickJsVm, VmCreateOptions};
use crate::wasm::CodemodeWasmModule;

pub const DEFAULT_REMOTE_MEMORY_LIMIT_BYTES: f64 = (32 * 1024 * 1024) as f64;

pub fn create_inline_codemode_sandbox<V: QuickJsVm + 'static>(
    wasm: Rc<dyn CodemodeWasmModule>,
    create_vm: Rc<dyn Fn(VmCreateOptions) -> Result<V, String>>,
    options: InlineCodemodeSandboxOptions,
) -> Result<InlineCodemodeSandbox, String> {
    let engine: Rc<dyn JsEngine> =
        Rc::new(WasmEngine { wasm, create_vm });
    InlineCodemodeSandbox::new(engine, options)
}

pub trait CodemodeSandboxDurableObjectHost {
    fn max_interrupt_budget(&self) -> f64;
    fn max_memory_limit_bytes(&self) -> f64;
    fn quickjs_wasm(&self) -> Rc<dyn CodemodeWasmModule>;
    fn create_vm(&self) -> Rc<dyn Fn(VmCreateOptions) -> Result<Box<dyn QuickJsVm>, String>>;

    fn execute(&self, request: CodemodeRemoteRequest, exchange: Rc<dyn crate::runtime::remote::Exchange>) {
        serve_codemode_remote(
            request,
            exchange,
            &CodemodeServeOptions {
                engine: Rc::new(WasmEngine {
                    wasm: self.quickjs_wasm(),
                    create_vm: self.create_vm(),
                }),
                max_interrupt_budget: Some(self.max_interrupt_budget()),
                max_memory_limit_bytes: Some(self.max_memory_limit_bytes()),
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_memory_remote() {
        assert_eq!(DEFAULT_REMOTE_MEMORY_LIMIT_BYTES, 33_554_432.0);
    }
}
