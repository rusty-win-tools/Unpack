// Keep the classic engine's crate::safe imports and safety tests intact.
#[path = r"..\..\..\src\archive.rs"]
pub mod archive;
#[path = r"..\..\..\src\create.rs"]
pub mod create;
#[path = r"..\..\..\src\safe.rs"]
pub mod safe;

#[cfg(test)]
#[path = r"..\..\..\src\tests.rs"]
mod tests;
