//! What the fuzz targets in `fuzz/` call. Only compiled there: `cargo fuzz` sets `cfg(fuzzing)`.

use std::hint::black_box;

/// Every reader of a coverage report or source map.
pub fn reports(text: &str) {
    use crate::cov::*;
    let _ = black_box((cobertura_files(text).is_ok(), jacoco_xml(text).is_ok(), coveragepy_lines(text).is_ok()));
    let _ = black_box((llvm_cov_files(text).is_ok(), llvm_cov_segments(text).is_ok(), dart_vm_coverage(text).is_ok()));
    black_box((lcov_files(text), go_cover_blocks(text), ruby_coverage_tsv(text)));
    black_box((source_map_sources(text), decode_data_uri(text)));
    for windows in [false, true] {
        black_box(locate_in_root("/r", "/r/app", text, windows));
    }
}

/// Every reader of a manifest, project file or configuration that works on text alone.
pub fn projects(text: &str) {
    black_box(crate::rust::parse_crate(text).is_some());
    black_box(crate::pbxproj::read_with(text, "", &|_| None).is_some());
    black_box(crate::dotnet::parse_proj("a/a.csproj", text));
    black_box(crate::swift::parse_package(text));
    black_box((crate::go::go_mod_module(text), crate::go::go_work_uses(text)));
    black_box((crate::jsconfig::strip_jsonc(text), crate::jsconfig::compile_js_regex(text)));
    black_box(crate::ruby::rspec_requires(text));
    black_box(crate::meson::parse::parse(text).is_ok());
}

/// The fingerprints and scanners that read source without a grammar.
pub fn scanners(text: &str) {
    crate::shell::read(text);
    black_box((crate::sql::clean(text), crate::sql::fp_sql(text), crate::sql::is_pgtap(text)));
    black_box((crate::ruby::fp_ruby(text), crate::php::fp_php(text)));
    black_box((crate::cfamily::fingerprint(text), crate::cfamily::includes(text), crate::cfamily::data_reads(text), crate::cfamily::defines_main(text)));
}
