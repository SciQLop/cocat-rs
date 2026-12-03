//! The classes a refused HTTP call raises: one per status a caller acts on, each carrying
//! the server's `status` and its `detail` text, which is also the message.

use cocat_client::LoginError;
use pyo3::create_exception;
use pyo3::exceptions::{PyConnectionError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyTuple, PyType};

create_exception!(
    cocat_rs,
    ServerError,
    PyValueError,
    "The server refused the call; `status` is its HTTP status, `detail` its own text."
);
create_exception!(
    cocat_rs,
    Unauthorized,
    ServerError,
    "401: the session expired or there is none; log in again."
);
create_exception!(
    cocat_rs,
    Forbidden,
    ServerError,
    "403: the account's role does not allow this."
);
create_exception!(
    cocat_rs,
    Conflict,
    ServerError,
    "409: the call clashes with the project's state, e.g. nothing to save."
);

static SERVER_NOT_FOUND: PyOnceLock<Py<PyType>> = PyOnceLock::new();
static SERVER_UNAVAILABLE: PyOnceLock<Py<PyType>> = PyOnceLock::new();

/// The class for a 404, also a [`crate::not_found`] class so one `except NotFound` covers a
/// missing project and a missing event; `create_exception!` takes a single base, hence `type()`.
fn server_not_found(py: Python<'_>) -> PyResult<&Bound<'_, PyType>> {
    SERVER_NOT_FOUND
        .get_or_try_init(py, || {
            let bases = PyTuple::new(
                py,
                [py.get_type::<ServerError>(), crate::not_found(py)?.clone()],
            )?;
            let namespace = PyDict::new(py);
            namespace.set_item("__doc__", "404: no such project or version on the server.")?;
            namespace.set_item("__module__", "cocat_rs")?;
            let class = py.import("builtins")?.getattr("type")?.call1((
                "ServerNotFound",
                bases,
                namespace,
            ))?;
            Ok(class.cast_into::<PyType>()?.unbind())
        })
        .map(|class| class.bind(py))
}

/// The class for a 502/503/504, the proxy saying its server is down: a `ServerError` for the
/// status, and a `ConnectionError` so that code working offline catches it with the rest.
fn server_unavailable(py: Python<'_>) -> PyResult<&Bound<'_, PyType>> {
    SERVER_UNAVAILABLE
        .get_or_try_init(py, || {
            let bases = PyTuple::new(
                py,
                [
                    py.get_type::<ServerError>(),
                    py.get_type::<PyConnectionError>(),
                ],
            )?;
            let namespace = PyDict::new(py);
            namespace.set_item(
                "__doc__",
                "502, 503 or 504: the server is down behind its proxy.",
            )?;
            namespace.set_item("__module__", "cocat_rs")?;
            let class = py.import("builtins")?.getattr("type")?.call1((
                "ServerUnavailable",
                bases,
                namespace,
            ))?;
            Ok(class.cast_into::<PyType>()?.unbind())
        })
        .map(|class| class.bind(py))
}

fn class_for(py: Python<'_>, status: u16) -> PyResult<Bound<'_, PyType>> {
    Ok(match status {
        401 => py.get_type::<Unauthorized>(),
        403 => py.get_type::<Forbidden>(),
        404 => server_not_found(py)?.clone(),
        409 => py.get_type::<Conflict>(),
        502..=504 => server_unavailable(py)?.clone(),
        _ => py.get_type::<ServerError>(),
    })
}

fn refused(py: Python<'_>, status: u16, detail: String) -> PyResult<PyErr> {
    refused_as(py, class_for(py, status)?, &detail.clone(), status, detail)
}

fn refused_as(
    py: Python<'_>,
    class: Bound<'_, PyType>,
    message: &str,
    status: u16,
    detail: String,
) -> PyResult<PyErr> {
    let error = PyErr::from_type(class, (message.to_owned(),));
    let value = error.value(py);
    value.setattr("status", status)?;
    value.setattr("detail", detail)?;
    Ok(error)
}

/// A refusal becomes its typed class, a server out of reach a `ConnectionError`; anything
/// else (a bad url, an answer no client understands) stays a `ValueError`.
pub fn http_error(error: LoginError) -> PyErr {
    let unreachable = error.unreachable();
    match error {
        LoginError::Refused { status, detail } => {
            Python::attach(|py| refused(py, status, detail).unwrap_or_else(|failure| failure))
        }
        LoginError::Http(error) if unreachable => {
            let server = error.url().map_or_else(
                || "the server".to_owned(),
                |url| url.origin().ascii_serialization(),
            );
            PyConnectionError::new_err(format!(
                "Cannot reach {server}: check the address (or COCAT_SERVER) and your network."
            ))
        }
        other => PyValueError::new_err(other.to_string()),
    }
}

/// The login route answers a wrong password with 400 `LOGIN_BAD_CREDENTIALS`, the code the
/// Python server used; to a caller it is an `Unauthorized`.
pub fn login_error(error: LoginError) -> PyErr {
    match error {
        LoginError::Refused { status, detail } if detail == "LOGIN_BAD_CREDENTIALS" => {
            Python::attach(|py| {
                let class = py.get_type::<Unauthorized>();
                refused_as(py, class, "wrong email or password", status, detail)
                    .unwrap_or_else(|failure| failure)
            })
        }
        other => http_error(other),
    }
}

pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = module.py();
    module.add("ServerError", py.get_type::<ServerError>())?;
    module.add("Unauthorized", py.get_type::<Unauthorized>())?;
    module.add("Forbidden", py.get_type::<Forbidden>())?;
    module.add("ServerNotFound", server_not_found(py)?)?;
    module.add("Conflict", py.get_type::<Conflict>())?;
    module.add("ServerUnavailable", server_unavailable(py)?)?;
    Ok(())
}
