//! ICorDebug interface declarations.
//!
//! Vtable slot order is declaration order in `cordebug.idl` / `cor.h`; it was extracted
//! mechanically (`python tools/idl_vtable.py <iface>`) rather than typed from memory,
//! because a wrong slot is an indirect call to the wrong function.
//!
//! Only the slots this spike calls are declared, plus every slot that precedes them —
//! trailing methods are omitted because we never index past what is here.

#![allow(non_snake_case, dead_code)]

use std::ffi::c_void;

use crate::com::{Guid, Hresult, IUnknownVtbl};
use crate::com_interface;

pub type MdToken = u32;
pub type MdTypeDef = u32;
pub type MdMethodDef = u32;
pub type MdFieldDef = u32;
pub type CorDbAddress = u64;
pub type HCorEnum = *mut c_void;
pub type Bool32 = i32;

// ---------------------------------------------------------------- CorElementType
// corhdr.h. Only the ones the walk switches on.
pub const ELEMENT_TYPE_BOOLEAN: u32 = 0x02;
pub const ELEMENT_TYPE_CHAR: u32 = 0x03;
pub const ELEMENT_TYPE_I1: u32 = 0x04;
pub const ELEMENT_TYPE_U1: u32 = 0x05;
pub const ELEMENT_TYPE_I2: u32 = 0x06;
pub const ELEMENT_TYPE_U2: u32 = 0x07;
pub const ELEMENT_TYPE_I4: u32 = 0x08;
pub const ELEMENT_TYPE_U4: u32 = 0x09;
pub const ELEMENT_TYPE_I8: u32 = 0x0a;
pub const ELEMENT_TYPE_U8: u32 = 0x0b;
pub const ELEMENT_TYPE_R4: u32 = 0x0c;
pub const ELEMENT_TYPE_R8: u32 = 0x0d;
pub const ELEMENT_TYPE_STRING: u32 = 0x0e;
pub const ELEMENT_TYPE_BYREF: u32 = 0x10;
pub const ELEMENT_TYPE_VALUETYPE: u32 = 0x11;
pub const ELEMENT_TYPE_CLASS: u32 = 0x12;
pub const ELEMENT_TYPE_ARRAY: u32 = 0x14;
pub const ELEMENT_TYPE_I: u32 = 0x18;
pub const ELEMENT_TYPE_U: u32 = 0x19;
pub const ELEMENT_TYPE_OBJECT: u32 = 0x1c;
pub const ELEMENT_TYPE_SZARRAY: u32 = 0x1d;

pub fn is_reference(t: u32) -> bool {
    matches!(
        t,
        ELEMENT_TYPE_CLASS
            | ELEMENT_TYPE_OBJECT
            | ELEMENT_TYPE_STRING
            | ELEMENT_TYPE_SZARRAY
            | ELEMENT_TYPE_ARRAY
            | ELEMENT_TYPE_BYREF
    )
}

pub fn is_primitive(t: u32) -> bool {
    matches!(
        t,
        ELEMENT_TYPE_BOOLEAN
            | ELEMENT_TYPE_CHAR
            | ELEMENT_TYPE_I1
            | ELEMENT_TYPE_U1
            | ELEMENT_TYPE_I2
            | ELEMENT_TYPE_U2
            | ELEMENT_TYPE_I4
            | ELEMENT_TYPE_U4
            | ELEMENT_TYPE_I8
            | ELEMENT_TYPE_U8
            | ELEMENT_TYPE_R4
            | ELEMENT_TYPE_R8
            | ELEMENT_TYPE_I
            | ELEMENT_TYPE_U
    )
}

// ---------------------------------------------------------------- ICorDebug
#[repr(C)]
pub struct ICorDebugVtbl {
    pub base: IUnknownVtbl,
    pub Initialize: unsafe extern "system" fn(*mut c_void) -> Hresult,
    pub Terminate: unsafe extern "system" fn(*mut c_void) -> Hresult,
    pub SetManagedHandler: unsafe extern "system" fn(*mut c_void, *mut c_void) -> Hresult,
    pub SetUnmanagedHandler: usize,
    pub CreateProcess_: usize,
    pub DebugActiveProcess:
        unsafe extern "system" fn(*mut c_void, u32, Bool32, *mut *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebug,
    ICorDebugVtbl,
    Guid::new(0x3d6f5f61, 0x7538, 0x11d3, [0x8d, 0x5b, 0x00, 0x10, 0x4b, 0x35, 0xe7, 0xef])
);

// ---------------------------------------------------------------- ICorDebugController
#[repr(C)]
pub struct ICorDebugControllerVtbl {
    pub base: IUnknownVtbl,
    pub Stop: unsafe extern "system" fn(*mut c_void, u32) -> Hresult,
    pub Continue: unsafe extern "system" fn(*mut c_void, Bool32) -> Hresult,
}
com_interface!(
    ICorDebugController,
    ICorDebugControllerVtbl,
    Guid::new(0x3d6f5f62, 0x7538, 0x11d3, [0x8d, 0x5b, 0x00, 0x10, 0x4b, 0x35, 0xe7, 0xef])
);

// ICorDebugProcess and ICorDebugAppDomain both derive from ICorDebugController, and this
// spike only ever uses them as one, so they carry the controller layout and reach it
// through `ComPtr::upcast`.
com_interface!(
    ICorDebugProcess,
    ICorDebugControllerVtbl,
    Guid::new(0x3d6f5f64, 0x7538, 0x11d3, [0x8d, 0x5b, 0x00, 0x10, 0x4b, 0x35, 0xe7, 0xef])
);
com_interface!(
    ICorDebugAppDomain,
    ICorDebugControllerVtbl,
    Guid::new(0x3d6f5f63, 0x7538, 0x11d3, [0x8d, 0x5b, 0x00, 0x10, 0x4b, 0x35, 0xe7, 0xef])
);

// ---------------------------------------------------------------- ICorDebugModule
#[repr(C)]
pub struct ICorDebugModuleVtbl {
    pub base: IUnknownVtbl,
    pub GetProcess: usize,
    pub GetBaseAddress: unsafe extern "system" fn(*mut c_void, *mut CorDbAddress) -> Hresult,
    pub GetAssembly: usize,
    pub GetName: unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut u16) -> Hresult,
    pub EnableJITDebugging: usize,
    pub EnableClassLoadCallbacks: usize,
    pub GetFunctionFromToken:
        unsafe extern "system" fn(*mut c_void, MdMethodDef, *mut *mut c_void) -> Hresult,
    pub GetFunctionFromRVA: usize,
    pub GetClassFromToken: usize,
    pub CreateBreakpoint: usize,
    pub GetEditAndContinueSnapshot: usize,
    pub GetMetaDataInterface:
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebugModule,
    ICorDebugModuleVtbl,
    Guid::new(0xdba2d8c1, 0xe5c5, 0x4069, [0x8c, 0x13, 0x10, 0xa7, 0xc6, 0xab, 0xf4, 0x3d])
);

// ---------------------------------------------------------------- ICorDebugFunction
#[repr(C)]
pub struct ICorDebugFunctionVtbl {
    pub base: IUnknownVtbl,
    pub GetModule: usize,
    pub GetClass: usize,
    pub GetToken: usize,
    pub GetILCode: usize,
    pub GetNativeCode: usize,
    pub CreateBreakpoint: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebugFunction,
    ICorDebugFunctionVtbl,
    Guid::new(0xCC7BCAF3, 0x8A68, 0x11d2, [0x98, 0x3C, 0x00, 0x00, 0xF8, 0x08, 0x34, 0x2D])
);

// ---------------------------------------------------------------- ICorDebugBreakpoint
// CreateBreakpoint hands back an ICorDebugFunctionBreakpoint, but Activate is slot 0 of its
// base, so the base layout is all this spike needs.
#[repr(C)]
pub struct ICorDebugBreakpointVtbl {
    pub base: IUnknownVtbl,
    pub Activate: unsafe extern "system" fn(*mut c_void, Bool32) -> Hresult,
    pub IsActive: unsafe extern "system" fn(*mut c_void, *mut Bool32) -> Hresult,
}
com_interface!(
    ICorDebugBreakpoint,
    ICorDebugBreakpointVtbl,
    Guid::new(0xCC7BCAE8, 0x8A68, 0x11d2, [0x98, 0x3C, 0x00, 0x00, 0xF8, 0x08, 0x34, 0x2D])
);

// ---------------------------------------------------------------- ICorDebugThread
#[repr(C)]
pub struct ICorDebugThreadVtbl {
    pub base: IUnknownVtbl,
    pub GetProcess: usize,
    pub GetID: usize,
    pub GetHandle: usize,
    pub GetAppDomain: usize,
    pub SetDebugState: usize,
    pub GetDebugState: usize,
    pub GetUserState: usize,
    pub GetCurrentException: usize,
    pub ClearCurrentException: usize,
    pub CreateStepper: usize,
    pub EnumerateChains: usize,
    pub GetActiveChain: usize,
    pub GetActiveFrame: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebugThread,
    ICorDebugThreadVtbl,
    Guid::new(0x938c6d66, 0x7fb6, 0x4f69, [0xb3, 0x89, 0x42, 0x5b, 0x89, 0x87, 0x32, 0x9b])
);

// ---------------------------------------------------------------- ICorDebugILFrame
#[repr(C)]
pub struct ICorDebugILFrameVtbl {
    pub base: IUnknownVtbl,
    // ICorDebugFrame
    pub GetChain: usize,
    pub GetCode: usize,
    pub GetFunction: usize,
    pub GetFunctionToken: usize,
    pub GetStackRange: usize,
    pub GetCaller: usize,
    pub GetCallee: usize,
    pub CreateStepper: usize,
    // ICorDebugILFrame
    pub GetIP: usize,
    pub SetIP: usize,
    pub EnumerateLocalVariables: usize,
    pub GetLocalVariable: usize,
    pub EnumerateArguments: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebugILFrame,
    ICorDebugILFrameVtbl,
    Guid::new(0x03E26311, 0x4F76, 0x11d3, [0x88, 0xC6, 0x00, 0x60, 0x97, 0x94, 0x54, 0x18])
);

// ---------------------------------------------------------------- ICorDebugValueEnum
#[repr(C)]
pub struct ICorDebugValueEnumVtbl {
    pub base: IUnknownVtbl,
    // ICorDebugEnum
    pub Skip: usize,
    pub Reset: usize,
    pub Clone: usize,
    pub GetCount: unsafe extern "system" fn(*mut c_void, *mut u32) -> Hresult,
    // ICorDebugValueEnum
    pub Next: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void, *mut u32) -> Hresult,
}
com_interface!(
    ICorDebugValueEnum,
    ICorDebugValueEnumVtbl,
    Guid::new(0xCC7BCB0A, 0x8A68, 0x11d2, [0x98, 0x3C, 0x00, 0x00, 0xF8, 0x08, 0x34, 0x2D])
);

// ---------------------------------------------------------------- ICorDebugValue family
#[repr(C)]
pub struct ICorDebugValueVtbl {
    pub base: IUnknownVtbl,
    pub GetType: unsafe extern "system" fn(*mut c_void, *mut u32) -> Hresult,
    pub GetSize: unsafe extern "system" fn(*mut c_void, *mut u32) -> Hresult,
    pub GetAddress: usize,
    pub CreateBreakpoint: usize,
}
com_interface!(
    ICorDebugValue,
    ICorDebugValueVtbl,
    Guid::new(0xCC7BCAF7, 0x8A68, 0x11d2, [0x98, 0x3C, 0x00, 0x00, 0xF8, 0x08, 0x34, 0x2D])
);

#[repr(C)]
pub struct ICorDebugReferenceValueVtbl {
    pub value: ICorDebugValueVtbl,
    pub IsNull: unsafe extern "system" fn(*mut c_void, *mut Bool32) -> Hresult,
    pub GetValue: usize,
    pub SetValue: usize,
    pub Dereference: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebugReferenceValue,
    ICorDebugReferenceValueVtbl,
    Guid::new(0xCC7BCAF9, 0x8A68, 0x11d2, [0x98, 0x3C, 0x00, 0x00, 0xF8, 0x08, 0x34, 0x2D])
);

#[repr(C)]
pub struct ICorDebugObjectValueVtbl {
    pub value: ICorDebugValueVtbl,
    pub GetClass: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    pub GetFieldValue:
        unsafe extern "system" fn(*mut c_void, *mut c_void, MdFieldDef, *mut *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebugObjectValue,
    ICorDebugObjectValueVtbl,
    Guid::new(0x18AD3D6E, 0xB7D2, 0x11d2, [0xBD, 0x04, 0x00, 0x00, 0xF8, 0x08, 0x49, 0xBD])
);

#[repr(C)]
pub struct ICorDebugArrayValueVtbl {
    pub value: ICorDebugValueVtbl,
    // ICorDebugHeapValue
    pub IsValid: usize,
    pub CreateRelocBreakpoint: usize,
    // ICorDebugArrayValue
    pub GetElementType: usize,
    pub GetRank: usize,
    pub GetCount: unsafe extern "system" fn(*mut c_void, *mut u32) -> Hresult,
    pub GetDimensions: usize,
    pub HasBaseIndicies: usize,
    pub GetBaseIndicies: usize,
    pub GetElement: usize,
    pub GetElementAtPosition:
        unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebugArrayValue,
    ICorDebugArrayValueVtbl,
    Guid::new(0x0405B0DF, 0xA660, 0x11d2, [0xBD, 0x02, 0x00, 0x00, 0xF8, 0x08, 0x49, 0xBD])
);

#[repr(C)]
pub struct ICorDebugStringValueVtbl {
    pub value: ICorDebugValueVtbl,
    // ICorDebugHeapValue
    pub IsValid: usize,
    pub CreateRelocBreakpoint: usize,
    // ICorDebugStringValue
    pub GetLength: unsafe extern "system" fn(*mut c_void, *mut u32) -> Hresult,
    pub GetString: unsafe extern "system" fn(*mut c_void, u32, *mut u32, *mut u16) -> Hresult,
}
com_interface!(
    ICorDebugStringValue,
    ICorDebugStringValueVtbl,
    Guid::new(0xCC7BCAFD, 0x8A68, 0x11d2, [0x98, 0x3C, 0x00, 0x00, 0xF8, 0x08, 0x34, 0x2D])
);

#[repr(C)]
pub struct ICorDebugGenericValueVtbl {
    pub value: ICorDebugValueVtbl,
    pub GetValue: unsafe extern "system" fn(*mut c_void, *mut c_void) -> Hresult,
}
com_interface!(
    ICorDebugGenericValue,
    ICorDebugGenericValueVtbl,
    Guid::new(0xCC7BCAF8, 0x8A68, 0x11d2, [0x98, 0x3C, 0x00, 0x00, 0xF8, 0x08, 0x34, 0x2D])
);

// ---------------------------------------------------------------- ICorDebugClass
#[repr(C)]
pub struct ICorDebugClassVtbl {
    pub base: IUnknownVtbl,
    pub GetModule: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> Hresult,
    pub GetToken: unsafe extern "system" fn(*mut c_void, *mut MdTypeDef) -> Hresult,
}
com_interface!(
    ICorDebugClass,
    ICorDebugClassVtbl,
    Guid::new(0xCC7BCAF5, 0x8A68, 0x11d2, [0x98, 0x3C, 0x00, 0x00, 0xF8, 0x08, 0x34, 0x2D])
);

// ---------------------------------------------------------------- IMetaDataImport
// cor.h, DECLARE_INTERFACE_(IMetaDataImport, IUnknown). Slots 0..17; nothing past EnumFields
// is used, so nothing past it is declared. Note CloseEnum returns void, not HRESULT.
#[repr(C)]
pub struct IMetaDataImportVtbl {
    pub base: IUnknownVtbl,
    pub CloseEnum: unsafe extern "system" fn(*mut c_void, HCorEnum),
    pub CountEnum: usize,
    pub ResetEnum: usize,
    pub EnumTypeDefs: usize,
    pub EnumInterfaceImpls: usize,
    pub EnumTypeRefs: usize,
    pub FindTypeDefByName:
        unsafe extern "system" fn(*mut c_void, *const u16, MdToken, *mut MdTypeDef) -> Hresult,
    pub GetScopeProps: usize,
    pub GetModuleFromScope: usize,
    pub GetTypeDefProps: usize,
    pub GetInterfaceImplProps: usize,
    pub GetTypeRefProps: usize,
    pub ResolveTypeRef: usize,
    pub EnumMembers: usize,
    pub EnumMembersWithName: usize,
    pub EnumMethods: usize,
    pub EnumMethodsWithName: unsafe extern "system" fn(
        *mut c_void,
        *mut HCorEnum,
        MdTypeDef,
        *const u16,
        *mut MdMethodDef,
        u32,
        *mut u32,
    ) -> Hresult,
    pub EnumFields: unsafe extern "system" fn(
        *mut c_void,
        *mut HCorEnum,
        MdTypeDef,
        *mut MdFieldDef,
        u32,
        *mut u32,
    ) -> Hresult,
}
com_interface!(
    IMetaDataImport,
    IMetaDataImportVtbl,
    Guid::new(0x7dac8207, 0xd3ae, 0x4c75, [0x9b, 0x67, 0x92, 0x80, 0x1a, 0x49, 0x7d, 0x44])
);

// ---------------------------------------------------------------- callback IIDs
pub const IID_ICORDEBUG_MANAGED_CALLBACK: Guid =
    Guid::new(0x3d6f5f60, 0x7538, 0x11d3, [0x8d, 0x5b, 0x00, 0x10, 0x4b, 0x35, 0xe7, 0xef]);
pub const IID_ICORDEBUG_MANAGED_CALLBACK2: Guid =
    Guid::new(0x250E5EEA, 0xDB5C, 0x4C76, [0xB6, 0xF3, 0x8C, 0x46, 0xF1, 0x2E, 0x32, 0x03]);
pub const IID_ICORDEBUG_MANAGED_CALLBACK3: Guid =
    Guid::new(0x264EA0FC, 0x2591, 0x49AA, [0x86, 0x8E, 0x83, 0x5E, 0x65, 0x15, 0x32, 0x3F]);
pub const IID_ICORDEBUG_MANAGED_CALLBACK4: Guid =
    Guid::new(0x322911AE, 0x16A5, 0x49BA, [0x84, 0xA3, 0xED, 0x69, 0x67, 0x81, 0x38, 0xA3]);
