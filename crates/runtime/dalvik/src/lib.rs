//! DEX runtime: verifier, interpreter, garbage collector and core library.
//!
//! The runtime contains no `unsafe`. Bytecode is structurally verified before
//! it runs, and registers are untyped as in Dalvik, so bytecode that confuses
//! types can corrupt its own objects but not memory. The security boundary
//! between apps is the process, not this crate.
//!
//! Not implemented: threads, reflection beyond class names, annotations,
//! `invoke-polymorphic`/`invoke-custom` (lambdas that were not desugared), and
//! JNI. Missing classes and methods raise `NoClassDefFoundError` and
//! `NoSuchMethodError`, naming what is missing.

#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod corelib;
mod heap;
mod interp;
pub mod text;
mod verify;
mod vm;

pub use heap::{Array, Kind, Object, Payload, Ref};
pub use vm::{
    ACC_STATIC, ClassDecl, ClassId, Host, Method, NativeFn, Static, Trap, Vm, VmConfig, VmResult,
    wide,
};
