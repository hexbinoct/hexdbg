//! The corpus PDBs, with the source as the oracle: every `// BREAK: name` marker line in
//! `Program.cs` must resolve to a sequence point, the IL→line map must round-trip, and the
//! locals the source declares must be in scope where the source says they are.
//!
//! These build `difftest/corpus/Basics` with `dotnet build` if it is not built. They fail
//! rather than skip when `dotnet` is missing — a run that silently thins out is the failure
//! mode this project keeps meeting (`CLAUDE.md`).

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    // crates/ppdb -> hexdbg -> repo root
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap().to_path_buf()
}

fn built(project: &str, framework: &str) -> PathBuf {
    let dir = repo_root().join("difftest").join("corpus").join(project);
    let dll = dir.join("bin").join("Debug").join(framework).join(format!("{project}.dll"));
    if !dll.is_file() {
        let status = Command::new("dotnet")
            .args(["build", "-f", framework, "-c", "Debug", "-v", "q", "--nologo"])
            .arg(&dir)
            .status()
            .expect("dotnet must be installed to build the corpus");
        assert!(status.success(), "dotnet build failed for {project}");
    }
    assert!(dll.is_file(), "built but no dll at {}", dll.display());
    dll
}

fn markers(source: &Path) -> Vec<(String, u32)> {
    let text = std::fs::read_to_string(source).unwrap();
    text.lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let idx = line.find("// BREAK:")?;
            let name = line[idx + 9..].split_whitespace().next()?.to_string();
            // The doc comment in Basics mentions "`// BREAK: name`" in prose; a marker is
            // an identifier, which is also what difftest's porter requires of one.
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            Some((name, i as u32 + 1))
        })
        .collect()
}

#[test]
fn a_breakpoint_path_resolves_the_way_netcoredbg_resolves_it() {
    // The document table of netcoredbg's own resolve test: two files named Program.cs.
    let docs = [
        "F:\\repo\\corpus\\ported\\VSCodeTestSrcBreakpointResolve\\folder\\Program.cs",
        "F:\\repo\\corpus\\ported\\VSCodeTestSrcBreakpointResolve\\Program.cs",
    ];
    let resolve = |p: &str| ppdb::resolve_document(&docs, p);
    // Exact, either separator spelling.
    assert_eq!(resolve("F:/repo/corpus/ported/VSCodeTestSrcBreakpointResolve/Program.cs"), Some(1));
    assert_eq!(resolve(docs[0]), Some(0));
    // A bare name, and a `..` with nothing to pop, take the shortest same-named document.
    assert_eq!(resolve("Program.cs"), Some(1));
    assert_eq!(resolve("../Program.cs"), Some(1));
    // A tail matches at a directory boundary, `.` and `..` folded first.
    assert_eq!(resolve("VSCodeTestSrcBreakpointResolve/Program.cs"), Some(1));
    assert_eq!(resolve("./VSCodeTestSrcBreakpointResolve/folder/../Program.cs"), Some(1));
    assert_eq!(resolve("folder/Program.cs"), Some(0));
    assert_eq!(resolve("ported/VSCodeTestSrcBreakpointResolve/folder/Program.cs"), Some(0));
    // A tail that is no document's, and a partial directory name, match nothing.
    assert_eq!(resolve("../wrong_folder/./Program.cs"), None);
    assert_eq!(resolve("./wrong_folder/Program.cs"), None);
    assert_eq!(resolve("older/Program.cs"), None);
    assert_eq!(resolve("Other.cs"), None);
    // An absolute path that is no document is nobody's, even with the right name.
    assert_eq!(resolve("/somewhere/else/Program.cs"), None);
    assert_eq!(resolve("D:/x/Program.cs"), None);
    // Case folds only where the file system does.
    let upper = resolve("./VSCodeTestSrcBreakpointResolve/PROGRAM.CS");
    assert_eq!(upper, if cfg!(windows) { Some(1) } else { None });
}

#[test]
fn basics_pdb_matches_its_assembly_and_names_its_source() {
    let dll = built("Basics", "net10.0");
    let (path, pdb) = ppdb::find_for_assembly(&dll).expect("find and match the PDB");
    assert_eq!(path.extension().unwrap(), "pdb");
    let program = repo_root().join("difftest/corpus/Basics/Program.cs");
    let doc = pdb.find_document(&program.to_string_lossy()).expect("Program.cs is a document");
    assert!(pdb.documents()[doc].name.ends_with("Program.cs"));
    // The PDB's own entry point agrees with the PE header's.
    let image = std::fs::read(&dll).unwrap();
    let pe = ppdb::pe::PeFile::parse(&image).unwrap();
    assert_eq!(pe.entry_point_token(), Some(pdb.entry_point_token()));
    assert_eq!(pe.entry_point_token().unwrap() >> 24, 0x06);
}

#[test]
fn every_break_marker_resolves_to_a_sequence_point_on_its_own_line() {
    for project in ["Basics", "Stepping", "Graphs", "Modern"] {
        let dll = built(project, "net10.0");
        let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
        let program = repo_root().join("difftest/corpus").join(project).join("Program.cs");
        let doc = pdb.find_document(&program.to_string_lossy()).unwrap();
        let markers = markers(&program);
        assert!(!markers.is_empty());
        for (name, line) in markers {
            let hits = pdb.resolve_line(doc, line);
            assert!(!hits.is_empty(), "{project}: marker {name} on line {line} did not resolve");
            for h in &hits {
                assert_eq!(h.line, line, "{project}: marker {name} bound to a different line");
                // And the reverse map agrees: that IL offset is on that line.
                let back = pdb.location(h.method_token, h.il_offset).unwrap();
                assert_eq!(back.start_line, line);
                assert_eq!(back.document, doc);
            }
        }
    }
}

#[test]
fn a_switch_expression_statement_binds_to_the_statement_not_to_an_arm() {
    // Modern.Classify: `var result = o switch { ... };` spans eight lines, and each arm's
    // point ends before the statement's does. Binding the line to the point ending soonest
    // put the breakpoint on the first arm, which stops only when that arm is taken (and
    // here it never is). The statement's own line, and its brace lines, bind to the
    // statement; an arm's line still binds to the arm.
    let dll = built("Modern", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let program = repo_root().join("difftest/corpus/Modern/Program.cs");
    let doc = pdb.find_document(&program.to_string_lossy()).unwrap();
    let marker = |name: &str| markers(&program).into_iter().find(|(n, _)| n == name).unwrap().1;
    let statement = marker("switch_statement");
    let first = &pdb.resolve_line(doc, statement)[0];
    let point = pdb.location(first.method_token, first.il_offset).unwrap();
    assert_eq!((point.start_line, point.end_line), (statement, marker("switch_return") - 1), "the whole statement, from its first line to its closing line");
    let lowest = pdb.sequence_points(first.method_token).iter().filter(|p| !p.hidden && p.start_line == statement).map(|p| p.il_offset).min().unwrap();
    assert_eq!(first.il_offset, lowest, "the statement's first point, not the switch expression's inside it");
    for line in [statement + 1, marker("switch_return") - 1] {
        let hit = &pdb.resolve_line(doc, line)[0];
        assert_eq!(hit.line, statement, "line {line}, inside the statement's span, binds to the statement");
    }
    for arm in ["arm_origin", "arm_when", "arm_tall", "arm_point", "arm_other"] {
        assert_eq!(pdb.resolve_line(doc, marker(arm))[0].line, marker(arm), "{arm} binds to its own line");
    }
}

#[test]
fn a_line_with_no_code_binds_to_the_next_line_that_has_some() {
    let dll = built("Basics", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let program = repo_root().join("difftest/corpus/Basics/Program.cs");
    let doc = pdb.find_document(&program.to_string_lossy()).unwrap();
    let text = std::fs::read_to_string(&program).unwrap();
    let call = text.lines().position(|l| l.contains("Probe(numbers")).unwrap() as u32 + 1;
    assert!(text.lines().nth(call as usize - 2).unwrap().trim().is_empty(), "expected a blank line before the call");
    // A blank line inside Main. Asking for it must bind to the next statement, the way
    // every .NET debugger does.
    let hits = pdb.resolve_line(doc, call - 1);
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|h| h.line == call), "{hits:?}");
    // Past the end of the file: nothing.
    assert!(pdb.resolve_line(doc, 100_000).is_empty());
}

#[test]
fn locals_follow_the_source_scopes() {
    let dll = built("Basics", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let program = repo_root().join("difftest/corpus/Basics/Program.cs");
    let doc = pdb.find_document(&program.to_string_lossy()).unwrap();
    let (_, probe) = markers(&program).into_iter().find(|(n, _)| n == "probe").unwrap();
    let hit = &pdb.resolve_line(doc, probe)[0];
    let names: Vec<String> = pdb
        .locals_at(hit.method_token, hit.il_offset)
        .into_iter()
        .filter(|l| !l.hidden)
        .map(|l| l.name)
        .collect();
    // `Probe` declares exactly one local, `total`; its parameters are not locals.
    assert_eq!(names, vec!["total"]);

    // Main's locals, at the IL of its first statement.
    let entry = pdb.entry_point_token();
    let first = pdb.sequence_points(entry).iter().find(|p| !p.hidden).unwrap();
    let mut main_names: Vec<String> = pdb
        .locals_at(entry, first.il_offset)
        .into_iter()
        .filter(|l| !l.hidden)
        .map(|l| l.name)
        .collect();
    main_names.sort();
    assert_eq!(
        main_names,
        vec!["chain", "flag", "lookup", "missing", "names", "numbers", "ratio", "text"]
    );
    // Nothing is in scope outside the method's IL range.
    assert!(pdb.locals_at(entry, 0x00FF_FFFF).is_empty());
}

#[test]
fn foreach_variable_is_scoped_to_the_loop() {
    // difftest/README.md records that sharpdbg lists a `foreach` variable as a local of
    // the method outside the loop, because the IL hoists the slot and it ignores scopes.
    // The PDB says otherwise, and this is the fact the engine must honour. `Shapes` has a
    // foreach in a synchronous method (a property getter); an async method's locals are
    // hoisted to state-machine fields and scoped by custom debug info instead, see below.
    let dll = built("Shapes", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let program = repo_root().join("difftest/corpus/Shapes/Program.cs");
    let text = std::fs::read_to_string(&program).unwrap();
    let doc = pdb.find_document(&program.to_string_lossy()).unwrap();
    let header = text.lines().position(|l| l.contains("foreach (")).expect("Shapes has a foreach") as u32 + 1;
    let var = text
        .lines()
        .nth(header as usize - 1)
        .unwrap()
        .split("foreach (var ")
        .nth(1)
        .and_then(|s| s.split_whitespace().next())
        .expect("foreach (var NAME in ...)")
        .to_string();
    let body = (header..header + 4)
        .find(|&l| text.lines().nth(l as usize - 1).is_some_and(|s| s.contains(&var) && !s.contains("foreach")))
        .expect("a body line using the variable");
    let at_header = &pdb.resolve_line(doc, header)[0];
    let at_body = &pdb.resolve_line(doc, body)[0];
    assert_eq!(at_header.method_token, at_body.method_token);
    let in_body = pdb.locals_at(at_body.method_token, at_body.il_offset);
    let scoped = in_body.iter().find(|l| l.name == var).expect("loop variable in scope in the body");
    assert!(scoped.scope_start > 0, "the loop variable is not in the method's outermost scope");
    // At IL 0 (method entry) the loop variable must not be in scope.
    assert!(pdb.locals_at(at_body.method_token, 0).iter().all(|l| l.name != var));
}

#[test]
fn an_async_method_hoists_its_locals_and_the_pdb_names_its_kickoff() {
    // Stepping.Main is async: in a Debug build the compiler hoists every local to a field
    // of the state machine so that `n` is not an IL local of MoveNext at all. Its scope
    // lives in the StateMachineHoistedLocalScopes custom debug info, which is async-frame
    // work the engine does not do yet. What the PDB does say today, and what the engine
    // needs first, is which user method the state machine came from.
    let dll = built("Stepping", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let program = repo_root().join("difftest/corpus/Stepping/Program.cs");
    let doc = pdb.find_document(&program.to_string_lossy()).unwrap();
    let (_, body_line) = markers(&program).into_iter().find(|(n, _)| n == "loop_body").unwrap();
    let hit = &pdb.resolve_line(doc, body_line)[0];
    assert!(pdb.locals_at(hit.method_token, hit.il_offset).iter().all(|l| l.name != "n"));
    let kickoff = pdb.kickoff_method(hit.method_token).expect("MoveNext has a kickoff method");
    assert_ne!(kickoff, hit.method_token);
    // For `async Task Main` the PE entry point is the compiler's synchronous `<Main>` stub,
    // not the user's method; the kickoff is the user's `Main`, which is where a
    // `stopAtEntry` should land. netcoredbg's `breakpoint_entry.cpp` handles exactly this.
    assert_ne!(kickoff, pdb.entry_point_token(), "async Main's entry point is the <Main> stub");
    // Neither the stub nor the kickoff carries user code: the user's statements are in
    // MoveNext. A stop-at-entry for an async Main therefore has to land in MoveNext at
    // its first user line, which is what netcoredbg's TrySetupAsyncEntryBreakpoint does.
    assert!(pdb.has_user_code(hit.method_token), "MoveNext has the user's sequence points");
    assert!(!pdb.has_user_code(kickoff), "the kickoff body is generated");
    assert!(!pdb.has_user_code(pdb.entry_point_token()), "the <Main> stub has none");
}

#[test]
fn a_line_inside_a_multi_line_statement_binds_to_that_statement() {
    // Collections' marker is on the third line of a three-line Console.WriteLine. A request
    // for that line must bind to the statement covering it (its first line), not to the
    // next statement that starts after it; difftest caught hexdbg doing the latter.
    let dll = built("Collections", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let program = repo_root().join("difftest/corpus/Collections/Program.cs");
    let doc = pdb.find_document(&program.to_string_lossy()).unwrap();
    let (_, marker) = markers(&program).into_iter().find(|(n, _)| n == "collections").unwrap();
    let text = std::fs::read_to_string(&program).unwrap();
    let first = (1..marker).rev().find(|&l| text.lines().nth(l as usize - 1).unwrap().contains("Console.WriteLine")).unwrap();
    assert!(first < marker, "the statement starts above the marker");
    let hits = pdb.resolve_line(doc, marker);
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|h| h.line == first), "bound to {:?}, expected line {first}", hits.iter().map(|h| h.line).collect::<Vec<_>>());
    let back = pdb.location(hits[0].method_token, hits[0].il_offset).unwrap();
    assert!(back.start_line == first && back.end_line >= marker);
}

#[test]
fn an_async_method_records_where_each_await_yields_and_resumes() {
    // Stepping.Main awaits once (`call_async`), DelayedAsync once (`inside_async`). The
    // async-method stepping information names, per await, the IL offset where the state
    // machine suspends and the one where its continuation re-enters: both after the
    // statement that awaits and before the next visible one, yield before resume. This is
    // what a step over an `await` is built from (netcoredbg's stepper_async.cpp).
    let dll = built("Stepping", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let program = repo_root().join("difftest/corpus/Stepping/Program.cs");
    let doc = pdb.find_document(&program.to_string_lossy()).unwrap();
    let at = |marker: &str| {
        let (_, line) = markers(&program).into_iter().find(|(n, _)| n == marker).unwrap();
        pdb.resolve_line(doc, line)[0].clone()
    };
    for (awaiting, next) in [("call_async", "before_loop"), ("inside_async", "async_return")] {
        let (hit, after) = (at(awaiting), at(next));
        assert_eq!(hit.method_token, after.method_token);
        let info = pdb.async_info(hit.method_token).expect("MoveNext carries async stepping information");
        assert_eq!(info.awaits.len(), 1, "{awaiting}: one await");
        let a = info.awaits[0];
        assert!(hit.il_offset < a.yield_offset && a.yield_offset < a.resume_offset && a.resume_offset < after.il_offset, "{awaiting}: {a:?} between IL_{:04X} and IL_{:04X}", hit.il_offset, after.il_offset);
        assert_eq!(info.next_await(hit.il_offset), Some(&a), "a step from the awaiting statement suspends at that await");
        assert_eq!(info.next_await(a.resume_offset), None, "inside the await's plumbing there is nothing to plant");
        assert_eq!(info.next_await(after.il_offset), None, "past it, nothing");
        assert!(pdb.last_user_offset(hit.method_token).unwrap() > after.il_offset);
        // A synchronous method has none.
        assert!(pdb.async_info(pdb.kickoff_method(hit.method_token).unwrap()).is_none());
    }
}

/// The `using` directives Roslyn records, read from `corpus/Linq`: a file-scoped namespace
/// and no `using` of its own, so the chain is the file's (empty) scope, then the project's
/// implicit global usings, then the root. Every method with code has them, including one
/// whose local scope has a nil import scope (line 138) -- it borrows its file's.
#[test]
fn the_implicit_global_usings_are_in_every_methods_import_chain() {
    let dll = built("Linq", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let mut with_code = 0;
    for token in 0x0600_0001u32..0x0600_0100 {
        if pdb.sequence_points(token).is_empty() {
            continue;
        }
        with_code += 1;
        let imports: Vec<&ppdb::Import> = pdb.imports(token).into_iter().flatten().collect();
        for ns in ["System", "System.Collections.Generic", "System.Linq"] {
            assert!(
                imports.contains(&&ppdb::Import::Namespace(ns.to_string())),
                "{token:08x} lacks `using {ns};`: {imports:?}"
            );
        }
    }
    assert!(with_code > 20, "only {with_code} methods with code");
    // A method that does not exist has no imports, rather than someone else's.
    assert!(pdb.imports(0x0600_ffff).is_empty());
}

#[test]
fn an_embedded_source_is_the_file_that_was_compiled() {
    // `corpus/Embedded` embeds every source and maps its directory to `/_/Embedded`: the
    // documents are named for a path that exists nowhere, and the text is in the PDB.
    let dll = built("Embedded", "net10.0");
    let (_, pdb) = ppdb::find_for_assembly(&dll).unwrap();
    let names: Vec<&str> = pdb.documents().iter().map(|d| d.name.as_str()).collect();
    for file in ["Program.cs", "Helper.cs"] {
        let doc = pdb.find_document(&format!("/_/Embedded/{file}")).unwrap_or_else(|| panic!("no /_/Embedded/{file} in {names:?}"));
        assert!(pdb.has_embedded_source(doc), "{file} is not embedded");
        let text = pdb.embedded_source(doc).unwrap().expect("the embedded text decodes");
        let on_disk = std::fs::read_to_string(repo_root().join("difftest/corpus/Embedded").join(file)).unwrap();
        assert_eq!(text, on_disk.trim_start_matches('\u{feff}'), "{file}");
    }
    // Every document of the build is embedded, the generated ones included.
    assert!((0..names.len()).all(|d| pdb.has_embedded_source(d)), "{names:?}");
    // An ordinary build embeds only what the SDK generated under obj/ (its default
    // `EmbedUntrackedSources`), never a source of the project's own.
    let (_, basics) = ppdb::find_for_assembly(&built("Basics", "net10.0")).unwrap();
    let embedded: Vec<&str> = (0..basics.documents().len()).filter(|&d| basics.has_embedded_source(d)).map(|d| basics.documents()[d].name.as_str()).collect();
    assert!(!embedded.is_empty() && embedded.iter().all(|n| n.replace('\\', "/").contains("/obj/")), "{embedded:?}");
    let program = basics.find_document(&repo_root().join("difftest/corpus/Basics/Program.cs").to_string_lossy()).unwrap();
    assert!(!basics.has_embedded_source(program) && basics.embedded_source(program).is_none());
}

