//! Try the importer from a terminal (the app drives the same functions).
//!
//! ```text
//! phone list                         devices under This PC (reads nothing else)
//! phone scan <device|folder>         month folders and items on it (reads only)
//! phone import <device|folder> [--from 2026-12-01] [--to 2026-12-07] [--dest F:\somewhere]
//! phone clone <source folder> <dest> [<dest>...]
//! ```
//!
//! `<device>` is part of a device's name ("iPhone"); anything with a slash is a folder.

use razor_import::device::DeviceSource;
use razor_import::*;
use std::path::PathBuf;

fn open(target: &str) -> anyhow::Result<Box<dyn DeviceSource>> {
    if target.contains('\\') || target.contains('/') {
        return Ok(Box::new(FolderDevice::at(target)));
    }
    #[cfg(windows)]
    {
        Ok(Box::new(ShellDevice::find(target)?))
    }
    #[cfg(not(windows))]
    anyhow::bail!("devices need Windows; pass a folder")
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        #[cfg(windows)]
        Some("list") => {
            let devs = list_devices()?;
            if devs.is_empty() {
                println!("No phones or cameras under This PC. Plug the iPhone in, unlock it and tap Trust.");
            }
            for d in devs {
                println!("{}{}  storages: {:?}\n  {}", d.name, if d.apple { " (Apple)" } else { "" }, d.storages, d.id);
            }
        }
        Some("scan") => {
            let dev = open(args.get(1).map(String::as_str).unwrap_or("iPhone"))?;
            let l = scan(&*dev)?;
            println!("{}: {} items in {} folders", l.device, l.items.len(), l.folders.len());
            for f in &l.folders {
                let path = if f.path.is_empty() { "(top level)" } else { f.path.as_str() };
                println!("  {path}  {} videos, {} photos, {} audio, {} other", f.videos, f.photos, f.audio, f.other);
            }
            let live = l.items.iter().filter(|i| i.live_photo).count();
            if live > 0 {
                println!("  ({live} of the videos are Live Photo motion)");
            }
            for n in &l.notes {
                println!("note: {n}");
            }
        }
        Some("import") => {
            let dev = open(args.get(1).map(String::as_str).unwrap_or("iPhone"))?;
            let mut opts = ImportOptions::for_device(dev.name());
            if let Some(d) = arg(&args, "--dest") {
                // Earlier imports are looked for next to the chosen folder.
                opts.dest = PathBuf::from(d);
                opts.media_root = None;
            }
            let from = arg(&args, "--from").and_then(|s| Ymd::parse(&s));
            let to = arg(&args, "--to").and_then(|s| Ymd::parse(&s));
            if let (Some(a), b) | (b @ None, Some(a)) = (from, to) {
                opts.selection = Selection::Dates { range: DateRange::new(a, b.unwrap_or(a)) };
            }
            let prober = FfprobeCli::find();
            let listing = scan(&*dev)?;
            let mut index = ManifestIndex::load(&opts.media_root());
            let p = plan(&listing, &opts, &index);
            println!("{} to copy, {} skipped, into {}", p.copy.len(), p.skipped.len(), opts.dest.display());
            let mut last = String::new();
            let r = run(&*dev, &p, &opts, &mut index, prober.as_ref().map(|p| p as &dyn Prober), &mut |pr| {
                let line = format!("{:>3}% {:?} {}", (pr.fraction() * 100.0) as u32, pr.phase, pr.name);
                if line != last {
                    println!("{line}");
                    last = line;
                }
            }, &CancelToken::new())?;
            println!("{}", r.summary());
            for w in &r.warnings {
                println!("warning: {w}");
            }
            for f in &r.failed {
                println!("failed: {} ({})", f.path, f.error);
            }
        }
        Some("clone") if args.len() >= 3 => {
            let opts = CloneOptions::new(&args[1], args[2..].iter().map(PathBuf::from).collect());
            let r = clone_folder(&opts, &mut |p| {
                if p.item_bytes == 0 {
                    println!("{:>3}% {}", (p.fraction() * 100.0) as u32, p.name);
                }
            }, &CancelToken::new())?;
            println!("{}", r.summary());
            for f in &r.report_files {
                println!("report: {}", f.display());
            }
        }
        _ => println!("usage: phone list | scan <device|folder> | import <device|folder> [--from D] [--to D] [--dest DIR] | clone <src> <dest>..."),
    }
    Ok(())
}
