//! `about:memory`: what every process uses memory for, as they said it just
//! before the page was made (Firefox's page of the name; Chromium shows the
//! same in `chrome://tracing`'s memory dumps). It has no script, and is of one
//! moment: loading it again asks again.

use std::fmt::Write as _;

use base::memory::Part;
use base::memory_dump::{ProcessMemoryDump, Source};

use crate::memory_instrumentation::{ProcessMemory, ProcessType, is_in_total};

/// The environment variable that has the processes keep a ledger of Rust's
/// allocations, read by the executable's allocator.
const LEDGER_VARIABLE: &str = "MACHOPO_MEMORY_PARTS";

const STYLE: &str = "\
:root { color-scheme: light dark; }
body { font: 13px/1.5 system-ui, sans-serif; margin: 24px auto; max-width: 720px; padding: 0 16px; }
h1 { font-size: 20px; }
h2 { font-size: 15px; margin: 28px 0 4px; overflow-wrap: anywhere; }
p { margin: 4px 0; }
table { border-collapse: collapse; width: 100%; }
th, td { border-bottom: 1px solid #8884; padding: 3px 8px; text-align: right; }
th:first-child, td:first-child { text-align: left; }
.part td:first-child { padding-left: 28px; }
.part, .note { opacity: 0.7; }
.sum { font-weight: 600; }
small { color: light-dark(#666, #aaa); margin-left: 8px; }
ul { margin: 12px 0; padding-left: 20px; }
";

/// The page for what `processes` have; `None` if they couldn't be asked.
pub(crate) fn markup(processes: Option<&[ProcessMemory]>) -> String {
    let mut page = format!(
        "<!DOCTYPE html><html lang=\"en\"><meta charset=\"utf-8\"><title>about:memory</title>\
         <style>{STYLE}</style><h1>Memory</h1>"
    );
    // Writing to a string doesn't fail.
    let _written = match processes {
        Some(processes) => write_processes(&mut page, processes),
        None => page.write_str("<p>The system had no thread to spare to ask the processes."),
    };
    page
}

fn write_processes(page: &mut String, processes: &[ProcessMemory]) -> std::fmt::Result {
    let all = processes
        .iter()
        .filter_map(|process| Some(process.total?.now))
        .fold(0, u64::saturating_add);
    write!(
        page,
        "<p class=\"sum\">{} processes, {}",
        processes.len(),
        megabytes(all)
    )?;
    write_how_to_read(page, processes)?;
    for process in processes {
        write_process(page, process)?;
    }
    Ok(())
}

/// Before the numbers: after them, nobody finds it.
fn write_how_to_read(page: &mut String, processes: &[ProcessMemory]) -> std::fmt::Result {
    write!(
        page,
        "<ul>\
         <li><b>Held</b> is the memory that is taken up now: the largest is where most of it \
         went. The rows add up to the process's total, but for the indented ones, which are in \
         the one above them already.\
         <li><b>In use</b> is what is still needed of it; the rest is mostly kept to be used \
         again. It can be the larger one: memory asked for and never written to takes up none. \
         \u{2013} means that nobody can say.\
         <li><b>Unaccounted</b> is what nobody can say the use of: the nearer to zero, the \
         better. It can be a little below, as the counts are taken one after another.\
         <li>What is under <b>GPU</b> and <b>Shared memory</b> is what they are used for. \
         Raster is what text and shapes are drawn with. Reserved was asked of the driver \
         ahead, and is empty yet. The GPU's Other is mostly the driver's own.\
         <li>The numbers are of when the page was opened: reload it for new ones."
    )?;
    let has_parts = |process: &ProcessMemory| {
        let dump = process.dump.as_ref();
        dump.is_some_and(|dump| dump.parts.is_some())
    };
    if processes.iter().any(has_parts) {
        write!(
            page,
            "<li>What is under <b>Rust</b> belongs to whoever asked for it. So what the HTTP cache \
             keeps of the pages is in Network, which got it; HTTP cache is what it finds it by. \
             Other is what nobody says anything of."
        )?;
    } else {
        write!(
            page,
            "<li>Start machopo with <code>{LEDGER_VARIABLE}=1</code> to see what Rust's memory is \
             used for. It costs some speed."
        )?;
    }
    write!(page, "</ul>")
}

/// What `source`'s memory is, for who doesn't know machopo.
fn what_it_is(source: Source) -> &'static str {
    match source {
        Source::V8 => "JavaScript's objects and code",
        Source::ArrayBuffers => "JavaScript's binary data, such as pieces of a video",
        Source::Rust => "machopo's own data, such as styles and layout",
        Source::DomHeap => "the elements of the pages",
        Source::Malloc => "the system's libraries, and others in C",
        Source::Gpu => "what the graphics card draws with",
        Source::SharedMemory => "shared by processes, and counted in each",
        Source::Program => "the data of machopo and its libraries, and the threads' stacks",
    }
}

fn write_process(page: &mut String, process: &ProcessMemory) -> std::fmt::Result {
    let what = match process.process_type {
        ProcessType::Browser => "Browser",
        ProcessType::Gpu => "GPU process",
        ProcessType::Renderer => "Renderer",
    };
    write!(page, "<h2>{what} {}", process.pid)?;
    if !process.site.is_empty() {
        write!(page, ": {}", escaped(&process.site))?;
    }
    write!(page, "</h2>")?;
    if let Some(total) = process.total {
        write!(
            page,
            "<p><span class=\"sum\">{}</span>, {} at most",
            megabytes(total.now),
            megabytes(total.peak)
        )?;
    } else {
        write!(page, "<p>The system doesn't say how much it has.")?;
    }
    match &process.dump {
        Some(dump) => write_dump(page, process, dump),
        None => write!(page, "<p class=\"note\">It didn't say what for in time."),
    }
}

fn write_dump(
    page: &mut String,
    process: &ProcessMemory,
    dump: &ProcessMemoryDump,
) -> std::fmt::Result {
    write!(page, "<table><tr><th>Source<th>In use<th>Held")?;
    let said = |bytes: Option<u64>| bytes.map_or_else(|| "–".to_owned(), megabytes);
    for source in Source::ALL {
        let amount = dump.of(source);
        // Every process has a little of some that aren't for it. What it is for may be
        // known where how much there is isn't.
        let most = amount.in_use.max(amount.held).unwrap_or(0);
        let most = most.max(dump.of_kinds(source));
        if most < TENTH / 2 {
            continue;
        }
        let apart = if is_in_total(source) {
            ""
        } else {
            " (not in the total)"
        };
        write!(
            page,
            "<tr><td>{}{apart}<small>{}</small><td>{}<td>{}",
            source.name(),
            what_it_is(source),
            said(amount.in_use),
            said(amount.held)
        )?;
        for (name, bytes) in within(dump, source) {
            write!(
                page,
                "<tr class=\"part\"><td>{name}<td>{}<td>",
                megabytes(bytes)
            )?;
        }
    }
    if let Some(unaccounted) = process.unaccounted() {
        let sign = if unaccounted < 0 { "−" } else { "" };
        write!(
            page,
            "<tr class=\"sum\"><td>Unaccounted<td><td>{sign}{}",
            megabytes(unaccounted.unsigned_abs())
        )?;
    }
    write!(page, "</table>")?;
    if dump.unanswered > 0 {
        write!(
            page,
            "<p class=\"note\">{} of its threads were busy and said nothing: what they have is \
             unaccounted.",
            dump.unanswered
        )?;
    }
    Ok(())
}

/// What `source`'s memory in use is made of, the largest first: Rust's parts,
/// where a ledger is kept, or the kinds of the GPU's and of shared memory.
fn within(dump: &ProcessMemoryDump, source: Source) -> Vec<(&'static str, u64)> {
    let mut all = match &dump.parts {
        Some(parts) if source == Source::Rust => Part::ALL
            .into_iter()
            // A part that only frees what others asked for is below zero for a
            // moment; one with nothing tells nobody anything.
            .map(|part| (part.name(), u64::try_from(parts.of(part)).unwrap_or(0)))
            .filter(|(_, bytes)| *bytes > 0)
            .collect(),
        _ => dump.kinds_by_name(source),
    };
    all.sort_by_key(|(_, bytes)| std::cmp::Reverse(*bytes));
    all
}

/// Of a megabyte: what isn't half as much reads as nothing.
const TENTH: u64 = (1 << 20) / 10;

/// To a tenth of one.
fn megabytes(bytes: u64) -> String {
    let tenths = bytes.saturating_add(TENTH / 2) / TENTH;
    format!("{}.{} MB", tenths / 10, tenths % 10)
}

/// `text` as markup that says it.
fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

#[cfg(test)]
mod tests {
    use base::memory::Usage;
    use base::memory_dump::{Amount, Kind};

    use super::*;

    const MIB: u64 = 1 << 20;

    fn renderer(dump: Option<ProcessMemoryDump>) -> ProcessMemory {
        ProcessMemory {
            process_type: ProcessType::Renderer,
            pid: 42,
            site: "https://a.example".to_owned(),
            total: Some(ipc::platform::ProcessMemory {
                now: 100 * MIB,
                peak: 200 * MIB,
            }),
            dump,
        }
    }

    fn dump() -> ProcessMemoryDump {
        let mut dump = ProcessMemoryDump::default();
        dump.add(Source::V8, Amount::new(10 * MIB, 20 * MIB));
        dump.add(
            Source::Rust,
            Amount {
                in_use: None,
                held: Some(30 * MIB),
            },
        );
        dump
    }

    #[test]
    fn it_says_what_each_process_has_and_what_is_left() {
        let mut dump = dump();
        dump.add(Source::Gpu, Amount::new(0, 40_000));
        let page = markup(Some(&[renderer(Some(dump))]));
        for said in [
            "1 processes, 100.0 MB",
            "<h2>Renderer 42: https://a.example</h2>",
            "100.0 MB</span>, 200.0 MB at most",
            "<td>V8<small>JavaScript's objects and code</small><td>10.0 MB<td>20.0 MB",
            "<td>Rust<small>machopo's own data, such as styles and layout</small><td>–<td>30.0 MB",
            "<td>Unaccounted<td><td>50.0 MB",
            LEDGER_VARIABLE,
        ] {
            assert!(page.contains(said), "{said}: {page}");
        }
        for not_said in ["DOM heap", "<td>GPU", "were busy", "class=\"part\""] {
            assert!(!page.contains(not_said), "{not_said}: {page}");
        }
    }

    /// The largest first, and what the driver has past them.
    #[test]
    fn the_kinds_are_under_the_gpus_and_shared_memory() {
        let mut dump = dump();
        dump.add(Source::Gpu, Amount::new(10 * MIB, 12 * MIB));
        dump.add(Source::SharedMemory, Amount::new(2 * MIB, MIB));
        dump.add_kind(Kind::Tiles, MIB);
        dump.add_kind(Kind::Images, 6 * MIB);
        dump.add_kind(Kind::DataPipes, 2 * MIB);
        let page = markup(Some(&[renderer(Some(dump))]));
        let at = |said: &str| page.find(said).unwrap_or_else(|| panic!("{said}: {page}"));
        // Whether the two are in the total is the platform's.
        let rows = [
            "<td>GPU",
            "<td>Images<td>6.0 MB",
            "<td>Other<td>3.0 MB",
            "<td>Tiles<td>1.0 MB",
            "<td>Shared memory",
            "<td>Data pipes<td>2.0 MB",
            "<td>Unaccounted",
        ];
        assert!(rows.map(at).is_sorted(), "{page}");
        assert_eq!(page.matches("class=\"part\"").count(), 4, "{page}");
    }

    /// Of a driver that doesn't say how much it has: nor is there an Other then.
    #[test]
    fn the_kinds_are_said_where_how_much_there_is_isnt() {
        let mut dump = dump();
        dump.add_kind(Kind::Tiles, 3 * MIB);
        let page = markup(Some(&[renderer(Some(dump))]));
        let gpu = page.find("<td>GPU").unwrap();
        let (head, kinds) = page[gpu..].split_once("<tr class=\"part\">").unwrap();
        assert!(head.ends_with("</small><td>–<td>–"), "{page}");
        assert!(
            kinds.starts_with("<td>Tiles<td>3.0 MB<td><tr class=\"sum\">"),
            "{page}"
        );
    }

    /// Before the first number of a process: how to read them.
    #[test]
    fn how_to_read_it_comes_first() {
        let page = markup(Some(&[renderer(Some(dump()))]));
        let first = page.find("<h2>Renderer").unwrap();
        for said in [
            "<b>Held</b>",
            "<b>In use</b>",
            "<b>Unaccounted</b>",
            "Reserved was asked of the driver",
            "The GPU's Other is",
            "reload it",
            LEDGER_VARIABLE,
        ] {
            assert!(page.find(said).unwrap() < first, "{said}: {page}");
        }
        assert!(!page.contains("HTTP cache"), "no parts to explain: {page}");
    }

    /// The largest first, and none that has nothing. How to have them isn't
    /// said then.
    #[test]
    fn the_parts_are_under_rusts() {
        let mut dump = dump();
        let mut parts = [0; Part::ALL.len()];
        parts[Part::Dom as usize] = 1 << 20;
        parts[Part::Layout as usize] = 3 << 20;
        parts[Part::Style as usize] = -5;
        dump.parts = Some(Usage::new(parts));
        dump.unanswered = 2;
        let page = markup(Some(&[renderer(Some(dump))]));
        let layout = page.find("<td>Layout<td>3.0 MB").unwrap();
        let dom = page.find("<td>DOM<td>1.0 MB").unwrap();
        assert!(page.find("<td>Rust<small>").unwrap() < layout && layout < dom);
        assert!(!page.contains("<td>Style<td>") && !page.contains("<td>Paint<td>"));
        assert!(!page.contains(LEDGER_VARIABLE));
        let kept = page
            .find("what the HTTP cache keeps of the pages is in Network")
            .unwrap();
        assert!(kept < layout, "how to read them comes first: {page}");
        assert!(page.contains("2 of its threads were busy"));
    }

    #[test]
    fn who_didnt_say_is_said() {
        let page = markup(Some(&[renderer(None)]));
        assert!(page.contains("didn't say what for in time"), "{page}");
        assert!(!page.contains("Unaccounted<td>"));
        assert!(markup(None).contains("no thread to spare"));
        let mut process = renderer(Some(dump()));
        process.total = None;
        let page = markup(Some(&[process]));
        assert!(page.contains("doesn't say how much"), "{page}");
        assert!(!page.contains("Unaccounted<td>"));
    }

    /// The sources may say more than there is.
    #[test]
    fn what_is_left_may_be_below_zero() {
        let mut dump = dump();
        dump.add(Source::Malloc, Amount::new(0, 80 * MIB));
        let page = markup(Some(&[renderer(Some(dump))]));
        assert!(page.contains("<td>Unaccounted<td><td>−30.0 MB"), "{page}");
    }

    #[test]
    fn a_name_is_no_markup() {
        let mut process = renderer(None);
        process.site = "<script>&".to_owned();
        let page = markup(Some(&[process]));
        assert!(page.contains(": &lt;script>&amp;</h2>"), "{page}");
    }

    #[test]
    fn bytes_are_rounded_to_a_tenth() {
        assert_eq!(megabytes(0), "0.0 MB");
        assert_eq!(megabytes(MIB), "1.0 MB");
        assert_eq!(megabytes(MIB * 3 / 2), "1.5 MB");
        assert_eq!(megabytes(1500 * MIB), "1500.0 MB");
        assert!(megabytes(u64::MAX).ends_with(" MB"));
    }
}
