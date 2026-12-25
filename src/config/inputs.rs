//! Record the files consulted during a synchronous configuration preview.
//! Outside a capture, readers do no extra filesystem I/O and retain no paths.
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

type Stamp = Option<(SystemTime, u64)>;

fn stamp(path: &Path) -> Stamp {
    let metadata = fs::metadata(path).ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

#[derive(Default)]
pub(crate) struct Inputs(BTreeMap<PathBuf, Stamp>);

thread_local! {
    static ACTIVE: RefCell<Option<Inputs>> = const { RefCell::new(None) };
}

// Include missing optional files so newly installed overrides are detected.
pub(crate) fn observe(path: &Path) {
    ACTIVE.with_borrow_mut(|capture| {
        if let Some(inputs) = capture
            && !inputs.0.contains_key(path)
        {
            inputs.0.insert(path.to_owned(), stamp(path));
        }
    });
}

impl Inputs {
    pub(crate) fn capture<T>(resolve: impl FnOnce() -> T) -> (T, Self) {
        struct Restore(Option<Inputs>);
        impl Drop for Restore {
            fn drop(&mut self) {
                ACTIVE.set(self.0.take());
            }
        }
        let _restore = Restore(ACTIVE.replace(Some(Self::default())));
        let result = resolve();
        (result, ACTIVE.take().unwrap())
    }

    pub(crate) fn unchanged(&self) -> bool {
        self.0
            .iter()
            .all(|(path, previous)| stamp(path) == *previous)
    }
}
