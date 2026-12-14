//! Bundled site extensions and virtual `"notist"` protocol modules (`notist/ssg`,
//! `notist/ssg/book`), independent of the selected presentation theme.
pub mod book;

/// Relative path of `notist/ssg` inside the built-in `"notist"` package.
pub const SSG_LIB_REL_PATH: &str = "ssg/lib.not";
/// Relative path of `notist/ssg/book` inside the built-in `"notist"` package.
pub const SSG_BOOK_REL_PATH: &str = "ssg/book.not";

/// Embedded `.not` source for `notist/ssg` (`notist/ssg/lib.not`).
pub const SSG_LIB_SOURCE: &str = include_str!("../../builtins/ssg/lib.not");
/// Embedded `.not` source for `notist/ssg/book` (`notist/ssg/book.not`).
pub const SSG_BOOK_SOURCE: &str = include_str!("../../builtins/ssg/book.not");

/// All virtual `.not` modules owned by `notist-ssg`, mounted under the single
/// built-in `"notist"` package (`notist/ssg` -> `ssg/lib.not`, `notist/ssg/book` -> `ssg/book.not`).
pub fn virtual_modules() -> [(&'static str, &'static str); 2] {
    [
        (SSG_LIB_REL_PATH, SSG_LIB_SOURCE),
        (SSG_BOOK_REL_PATH, SSG_BOOK_SOURCE),
    ]
}

/// Mount `notist-ssg`'s virtual modules (`notist/ssg`, `notist/ssg/book`) onto a
/// [`notist::PackageImportContext`].
pub fn mount_virtual_modules(ctx: &mut notist::PackageImportContext) {
    ctx.mount_notist_modules(virtual_modules());
}

/// Canonical `TypeId` for `notist/ssg`'s `Page` struct (`notist/ssg/lib.not::Page`).
pub fn ssg_page_type_id() -> notist_core::TypeId {
    notist_core::TypeId::new("notist/ssg/lib.not", "Page")
}

/// Canonical `TypeId` for `notist/ssg/book`'s `Collapsed` struct (`notist/ssg/book.not::Collapsed`).
pub fn book_collapsed_type_id() -> notist_core::TypeId {
    notist_core::TypeId::new("notist/ssg/book.not", "Collapsed")
}
