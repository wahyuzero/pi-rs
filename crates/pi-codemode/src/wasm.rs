use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub trait CodemodeWasmModule {}

pub trait WasmCompiler {
    fn compile(&self, bytes: &[u8]) -> Result<Rc<dyn CodemodeWasmModule>, String>;
}

pub trait WasmSourceReader {
    fn read(&self, resolved_path: &str) -> Result<Vec<u8>, String>;
}

struct CachedModule(Rc<dyn CodemodeWasmModule>);

pub struct WasmModuleCache<'a> {
    host: &'a dyn WasmHost,
    entries: RefCell<HashMap<String, Result<CachedModule, String>>>,
}

pub trait WasmHost {
    fn source_reader(&self) -> &dyn WasmSourceReader;
    fn compiler(&self) -> &dyn WasmCompiler;
}

impl<'a> WasmModuleCache<'a> {
    pub fn new(host: &'a dyn WasmHost) -> WasmModuleCache<'a> {
        WasmModuleCache { host, entries: RefCell::new(HashMap::new()) }
    }

    pub fn load_quickjs_wasm(&self, path: Option<&str>) -> Result<Rc<dyn CodemodeWasmModule>, String> {
        let resolved = path.expect("wasm path must be fully resolved on host");
        if let Some(entry) = self.entries.borrow().get(resolved) {
            return match entry {
                Ok(m) => Ok(m.0.clone()),
                Err(e) => Err(e.clone()),
            };
        }
        let bytes = self.host.source_reader().read(resolved);
        match bytes {
            Err(e) => Err(e),
            Ok(bytes) => match self.host.compiler().compile(&bytes) {
                Ok(m) => {
                    self.entries.borrow_mut().insert(resolved.to_string(), Ok(CachedModule(m.clone())));
                    Ok(m)
                }
                Err(e) => {
                    self.entries.borrow_mut().remove(resolved);
                    Err(e)
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct FakeHost {
        fails_first: Cell<u32>,
        reads: Cell<u32>,
    }

    struct FakeModule;
    impl CodemodeWasmModule for FakeModule {}

    impl WasmSourceReader for FakeHost {
        fn read(&self, _path: &str) -> Result<Vec<u8>, String> {
            self.reads.set(self.reads.get() + 1);
            Ok(vec![0, 1, 2])
        }
    }

    impl WasmCompiler for FakeHost {
        fn compile(&self, _bytes: &[u8]) -> Result<Rc<dyn CodemodeWasmModule>, String> {
            if self.fails_first.get() > 0 {
                self.fails_first.set(self.fails_first.get() - 1);
                return Err("compile failed".into());
            }
            Ok(Rc::new(FakeModule))
        }
    }

    impl WasmHost for FakeHost {
        fn source_reader(&self) -> &dyn WasmSourceReader {
            self
        }
        fn compiler(&self) -> &dyn WasmCompiler {
            self
        }
    }

    #[test]
    fn cache_per_path_and_retry_after_fail() {
        let host = FakeHost { fails_first: Cell::new(1), reads: Cell::new(0) };
        let cache = WasmModuleCache::new(&host);
        assert_eq!(cache.load_quickjs_wasm(Some("/w/quickjs.wasm")).err().unwrap(), "compile failed");
        assert!(cache.load_quickjs_wasm(Some("/w/quickjs.wasm")).is_ok());
        assert!(cache.load_quickjs_wasm(Some("/w/quickjs.wasm")).is_ok());
        assert_eq!(host.reads.get(), 2, "read once per successful compile");
    }
}
