use std::fs::{self, File};
use std::io::{BufReader, Read};
use std::path::PathBuf;

use clap::Parser;
use object::{Object, ObjectSymbol};
use serde::Serialize;
use trace_alloc::dump::{Event, EventStream};

#[derive(Serialize)]
struct Sample {
    acc_bytes: u64,
    alive_bytes: usize,
    peak_alive_bytes: usize,
    realloc_growth_count: u64,
    realloc_shrink_count: u64,
    call_chain: Vec<String>,
}

#[derive(Parser)]
struct Args {
    dump: PathBuf,
}

fn main() {
    let args = Args::parse();
    let file = File::open(args.dump).unwrap();
    let dump = BufReader::new(file);
    let mut bytes = dump.bytes().map(|it| it.unwrap());

    let mut syms = vec![];
    for ev in EventStream::new(&mut bytes) {
        let ev = ev.unwrap();
        match ev {
            Event::LoadELf { rt_addr, path } => {
                update_symbols(&mut syms, rt_addr, path);
            }
            Event::Sample {
                acc_bytes,
                alive_bytes,
                peak_alive_bytes,
                realloc_growth_count,
                realloc_shrink_count,
                call_chain,
            } => {
                let mut call_chain_syms = vec![];
                for rt_addr in call_chain {
                    if rt_addr == 0 {
                        continue;
                    }
                    let sym_name = match syms.binary_search_by_key(&rt_addr, |(a, ..)| *a) {
                        Ok(i) => {
                            let (_, _, name) = unsafe { syms.get_unchecked(i) };
                            addr2line::demangle_auto(name.into(), None).to_string()
                        }
                        Err(0) => format!("0x{rt_addr:x}"),
                        Err(i) => {
                            let (start, size, name) = unsafe { syms.get_unchecked(i - 1) };
                            let name = addr2line::demangle_auto(name.into(), None).to_string();
                            if rt_addr < start + size {
                                name
                            } else {
                                format!("{name}+0x{:x}", rt_addr - (start + size))
                            }
                        }
                    };
                    call_chain_syms.push(sym_name);
                }
                let json = serde_json::to_string_pretty(&Sample {
                    acc_bytes,
                    alive_bytes,
                    peak_alive_bytes,
                    realloc_growth_count,
                    realloc_shrink_count,
                    call_chain: call_chain_syms,
                })
                .unwrap();
                println!("{}", json);
            }
        }
    }
}

fn update_symbols(syms: &mut Vec<(u64, u64, String)>, rt_addr: u64, path: PathBuf) {
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    let obj = object::File::parse(&*bytes).unwrap();

    for sym in obj.symbols() {
        let sym_rt_addr = rt_addr + sym.address();
        let sym_name = sym.name().unwrap().to_string();
        syms.push((sym_rt_addr, sym.size(), sym_name));
    }
    syms.sort_unstable_by_key(|(a, ..)| *a);
}
