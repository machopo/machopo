//! Checks the V8 behaviour and the `v8` fork's changes that this crate's
//! safety argument (`crates/bindings/soundness.md`) relies on: an upgrade
//! or rebase that changes them fails the build instead of quietly
//! invalidating the argument.
//! The slot type itself (`v8::cppgc::TracedSlot`) lives in our fork, so a
//! changed signature there is a compile error, not something to check here.
//!
//! This finds the `v8` crate's sources where its build script says the
//! crate is (`DEP_V8_ROOT`). Set `MACHOPO_V8_CRATE_DIR` to override.

use std::env;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=MACHOPO_V8_CRATE_DIR");
    println!("cargo:rerun-if-env-changed=DEP_V8_ROOT");
    let v8_crate = v8_crate_dir();
    check(&v8_crate);
}

fn check(v8_crate: &Path) {
    let expect = |file: &str, snippets: &[&str]| {
        let path = v8_crate.join(file);
        println!("cargo:rerun-if-changed={}", path.display());
        let text = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        let text = normalize(&text);
        for snippet in snippets {
            assert!(
                text.contains(&normalize(snippet)),
                "{} no longer contains `{snippet}`; review crates/bindings/soundness.md against it",
                path.display()
            );
        }
    };

    // Our fork writes a new object's Rust data in `RustObj`'s constructor,
    // which cppgc runs before its "fully constructed" release store. That is
    // why a new object needs no fences before a marker reads it (soundness.md,
    // "Concurrent marking"); a rebase that loses it would bring the data race
    // back silently.
    expect(
        "src/support.h",
        &["RustObj(RustObjInit init, void* data) { init(this, data); }"],
    );
    expect(
        "src/binding.cc",
        &[
            "return cppgc::MakeGarbageCollected<RustObj>( heap->GetAllocationHandle(), cppgc::AdditionalBytes(size), init, data);",
        ],
    );
    expect("src/cppgc.rs", &["init_rust_obj::<T>,"]);
    expect(
        "v8/include/cppgc/allocation.h",
        &[
            "T* object = ::new (memory) T(std::forward<Args>(args)...); MakeGarbageCollectedTraitBase<T>::MarkObjectAsFullyConstructed(object);",
        ],
    );

    // `TracedSlot` reads the C++ object as one atomic pointer.
    expect(
        "v8/include/v8-handle-base.h",
        &["internal::Address* location_ = nullptr;"],
    );
    expect(
        "v8/include/v8-traced-handle.h",
        &[
            "void SetSlotThreadSafe(internal::Address* new_val, std::memory_order order = std::memory_order_relaxed) { reinterpret_cast<std::atomic<internal::Address*>*>(&slot())->store(new_val, order); }",
            "const internal::Address* GetSlotThreadSafe() const { return reinterpret_cast<const std::atomic<internal::Address*>*>(&slot()) ->load(std::memory_order_relaxed); }",
            // `Reset(isolate, local)` is an assigning store: it marks the
            // value if marking is running.
            "this->SetSlotThreadSafe( this->NewFromNonEmptyValue( isolate, *other, &this->slot(), internal::TracedReferenceStoreMode::kAssigningStore, internal::TracedReferenceHandling::kDefault), std::memory_order_release);",
        ],
    );
    // `v8::Object::wrap` tags: the embedder's are 1 to 0x6eff, below V8's own
    // (for the objects V8 itself wraps). This crate's tags (the elise heap's
    // objects', `check_wrap_tags`'s probe) are among them, so with tag checks
    // (`check_wrap_tags` in `src/script_state.rs`) nothing V8 wraps unwraps as
    // a DOM object.
    expect(
        "v8/include/v8-sandbox.h",
        &[
            "kFirstObjectWrappableTag = 1, kFirstEmbedderWrappableTag = kFirstObjectWrappableTag,",
            "kLastEmbedderWrappableTag = 0x6eff,",
            "kFirstV8InternalWrappableTag = 0x6f00,",
        ],
    );
    // How V8 makes `TracedSlot` safe to trace concurrently, and to destroy
    // from a finalizer.
    expect(
        "v8/src/handles/traced-handles-inl.h",
        &[
            "reinterpret_cast<std::atomic<Address>*>(&object_)->store( object.ptr(), std::memory_order_release);",
            "const bool needs_black_allocation = is_marking_ && store_mode != TracedReferenceStoreMode::kInitializingStore;",
            "if (needs_black_allocation) { WriteBarrier::MarkingFromTracedHandle(isolate_, object); }",
        ],
    );
    expect(
        "v8/src/handles/traced-handles.cc",
        &[
            "if (is_sweeping_on_mutator_thread_) { return; }",
            "node.set_raw_object<AccessMode::ATOMIC>(kNullAddress); return;",
            "Tagged<Object>(reinterpret_cast<std::atomic<Address>*>(location)->load( std::memory_order_acquire));",
        ],
    );
    expect(
        "v8/include/v8-cppgc.h",
        &[
            "static void Trace(Visitor* visitor, const void* self) { static_cast<v8::JSVisitor*>(visitor)->Trace( *static_cast<const v8::TracedReference<T>*>(self)); }",
        ],
    );
    // `v8::Object::wrap` has a marking barrier: wrapping while marking is
    // running, after the wrapper was marked, still marks the wrapped object
    // (soundness.md, I14).
    expect(
        "v8/src/objects/cpp-heap-object-wrapper-inl.h",
        &[
            "WriteBarrier::ForCppHeapPointer( object_, object_->RawCppHeapPointerField(offset_), instance);",
        ],
    );
    // Two-phase embedder marking: `InitializeMarking` initializes the embedder
    // marker so V8 can create locals without starting background threads, and
    // `StartMarking` releases those background threads only after V8's marking
    // worklists, barriers and traced handles are initialized.
    expect(
        "v8/src/heap/cppgc-js/cpp-heap.cc",
        &[
            "if (embedder_marking_started_) embedder_marking_->Initialize();",
            "if (embedder_marks()) embedder_marking_->Start(); marking_done_ = false;",
        ],
    );
}

/// Collapses every run of whitespace to one space.
fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The `v8` crate's directory, which its build script gives its dependents
/// (our fork says `links = "v8"`): a git checkout of the fork's crate
/// commit, or a checkout of the fork itself patched in to work on it.
fn v8_crate_dir() -> PathBuf {
    if let Some(dir) = env::var_os("MACHOPO_V8_CRATE_DIR") {
        return PathBuf::from(dir);
    }
    match env::var_os("DEP_V8_ROOT") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => panic!(
            "the v8 crate gave no DEP_V8_ROOT (our fork's build script does); set MACHOPO_V8_CRATE_DIR"
        ),
    }
}
