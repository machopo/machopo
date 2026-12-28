//! What a page hears of the GPU's work: `WebGLQuery` and `WebGLSync`.

use dom::{WebGlBinding, WebGlObjectKind};
use webgl::{Counted, Parameter};

use super::{ApiCx, ApiError, Context, Object, object_or_null, query_of, sync_of};
use crate::typed::WebGlParameterRet;

// What is counted while a page draws.

/// Where a context has the query that counts what `target` does.
fn counted(target: u32) -> Option<WebGlBinding> {
    Counted::of(target).map(|counted| match counted {
        Counted::Samples => WebGlBinding::SamplesQuery,
        Counted::Primitives => WebGlBinding::PrimitivesQuery,
    })
}

pub(crate) fn create_query<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
) -> Result<Object<'gc>, ApiError> {
    let query = cx.with_webgl(this, webgl::Context::create_query);
    Ok(cx.create_webgl_object(WebGlObjectKind::Query(query)))
}

pub(crate) fn delete_query<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    query: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(object) = query {
        let query = query_of(cx, object);
        if cx.with_webgl(this, |context| context.delete_query(query)) {
            cx.unbind_webgl_object(this, object);
        }
    }
    Ok(())
}

pub(crate) fn is_query<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    query: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(query.is_some_and(|query| {
        let query = query_of(cx, query);
        cx.with_webgl(this, |context| context.is_query(query))
    }))
}

pub(crate) fn begin_query<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    object: Object<'gc>,
) -> Result<(), ApiError> {
    let at = counted(target);
    let current = at.and_then(|at| cx.webgl_bound(this, at));
    let current = current.map(|current| query_of(cx, current));
    let query = query_of(cx, object);
    if cx.with_webgl(this, |context| context.begin_query(target, query, current))
        && let Some(at) = at
    {
        cx.set_webgl_bound(this, at, Some(object));
    }
    Ok(())
}

pub(crate) fn end_query<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
) -> Result<(), ApiError> {
    let at = counted(target);
    let current = at.and_then(|at| cx.webgl_bound(this, at));
    let current = current.map(|current| query_of(cx, current));
    if cx.with_webgl(this, |context| context.end_query(target, current))
        && let Some(at) = at
    {
        cx.set_webgl_bound(this, at, None);
    }
    Ok(())
}

/// `getQuery`: the one that counts, if a page asks for that.
pub(crate) fn get_query<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    target: u32,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let object = counted(target).and_then(|at| cx.webgl_bound(this, at));
    let current = object.map(|object| query_of(cx, object));
    let is_it = cx.with_webgl(this, |context| {
        context.is_current_query(target, name, current)
    });
    Ok(object_or_null(cx, this, object.filter(|_| is_it)))
}

pub(crate) fn get_query_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    query: Object<'gc>,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let query = query_of(cx, query);
    let parameter = cx.with_webgl(this, |context| context.query_parameter(query, name));
    Ok(WebGlParameterRet::Value(parameter))
}

// Whether the GPU has done what a page asked for before.

pub(crate) fn fence_sync<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    condition: u32,
    flags: u32,
) -> Result<Option<Object<'gc>>, ApiError> {
    let sync = cx.with_webgl(this, |context| context.fence_sync(condition, flags));
    Ok(sync.map(|sync| cx.create_webgl_object(WebGlObjectKind::Sync(sync))))
}

pub(crate) fn is_sync<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sync: Option<Object<'gc>>,
) -> Result<bool, ApiError> {
    Ok(sync.is_some_and(|sync| {
        let sync = sync_of(cx, sync);
        cx.with_webgl(this, |context| context.is_sync(sync))
    }))
}

pub(crate) fn delete_sync<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sync: Option<Object<'gc>>,
) -> Result<(), ApiError> {
    if let Some(sync) = sync {
        let sync = sync_of(cx, sync);
        cx.with_webgl(this, |context| context.delete_sync(sync));
    }
    Ok(())
}

pub(crate) fn client_wait_sync<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sync: Object<'gc>,
    flags: u32,
    timeout: i64,
) -> Result<u32, ApiError> {
    let sync = sync_of(cx, sync);
    // WebIDL has the same bits for one without a sign.
    let timeout = timeout.cast_unsigned();
    Ok(cx.with_webgl(this, |context| {
        context.client_wait_sync(sync, flags, timeout)
    }))
}

pub(crate) fn wait_sync<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sync: Object<'gc>,
    flags: u32,
    timeout: i64,
) -> Result<(), ApiError> {
    let sync = sync_of(cx, sync);
    cx.with_webgl(this, |context| context.wait_sync(sync, flags, timeout));
    Ok(())
}

pub(crate) fn get_sync_parameter<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Context<'gc>,
    sync: Object<'gc>,
    name: u32,
) -> Result<WebGlParameterRet<'gc>, ApiError> {
    let sync = sync_of(cx, sync);
    let parameter: Parameter = cx.with_webgl(this, |context| context.sync_parameter(sync, name));
    Ok(WebGlParameterRet::Value(parameter))
}
