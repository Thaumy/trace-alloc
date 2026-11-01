use std::ops::Range;
use std::path::PathBuf;

use crate::dump::record::{Record, RecordStream};

mod record;

#[derive(Clone, Debug)]
pub enum Event {
    Sample {
        acc_bytes: u64,
        alive_bytes: usize,
        peak_alive_bytes: usize,
        realloc_growth_count: u64,
        realloc_shrink_count: u64,

        call_chain: Box<[u64]>,
    },
    LoadELf {
        rt_addr: u64,
        path: PathBuf,
    },
}

pub struct EventStream<'a, S> {
    stream: RecordStream<'a, S>,
}

impl<'a, S> EventStream<'a, S>
where
    S: Iterator<Item = u8>,
{
    pub fn new(s: &'a mut S) -> Self {
        Self {
            stream: RecordStream::new(s),
        }
    }
}

impl<'a, S> Iterator for EventStream<'a, S>
where
    S: Iterator<Item = u8>,
{
    type Item = Result<Event, Range<u64>>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut counts = None;

        let stream = &mut self.stream;
        let start = stream.offset();

        loop {
            match (counts, stream.next()?) {
                (None, Ok(Record::C(c))) => {
                    counts = Some(c);
                }
                (Some(counts), Ok(Record::A(call_chain))) => {
                    return Some(Ok(Event::Sample {
                        acc_bytes: counts[0],
                        alive_bytes: counts[1] as _,
                        peak_alive_bytes: counts[2] as _,
                        realloc_growth_count: counts[3],
                        realloc_shrink_count: counts[4],
                        call_chain,
                    }));
                }
                (None, Ok(Record::E(rt_addr, path))) => {
                    return Some(Ok(Event::LoadELf { rt_addr, path }));
                }
                (_, Err(range)) => return Some(Err(range)),
                _ => return Some(Err(start..stream.offset())),
            }
        }
    }
}
