//! Fixed-form capacity diagnostics without introducing another error-code API.

/// The maximum is inclusive. Keep the count in u64 so declared archive sizes need not be narrowed.
pub(crate) fn check_declared(name: &str, maximum: usize, count: u64) -> Result<(), String> {
    if count > maximum as u64 {
        return Err(format!("limit {name} ({maximum}) exceeded: count {count}"));
    }
    Ok(())
}

/// Check an in-memory count against the inclusive maximum.
pub(crate) fn check(name: &str, maximum: usize, count: usize) -> Result<(), String> {
    check_declared(name, maximum, count as u64)
}

/// Check a live refusal's reported count, allowing the writer's optional path prefix.
#[cfg(test)]
pub(crate) fn reports_document_overflow(reason: &str) -> bool {
    let maximum = crate::persistence::MAX_DOCUMENT_BYTES;
    let prefix = format!("limit document_bytes ({maximum}) exceeded: count ");
    reason
        .split_once(&prefix)
        .is_some_and(|(path, count)| (path.is_empty() || path.ends_with(": ")) && count.parse::<usize>().is_ok_and(|count| count > maximum))
}

#[cfg(test)]
mod tests;
