use std::ffi::OsString;
use std::ops::Range;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

struct Offset<S> {
    stream: S,
    offset: u64,
}

impl<S> Iterator for Offset<S>
where
    S: Iterator<Item = u8>,
{
    type Item = u8;

    fn next(&mut self) -> Option<Self::Item> {
        let b = self.stream.next()?;
        self.offset += 1;
        Some(b)
    }
}

pub enum Record {
    E(u64, PathBuf),
    A(Box<[u64]>),
    C([u64; 5]),
}

enum State {
    Pending,
    HeadE,
    HeadC,
    HeadA,
    ErrStart(u64),
}

pub struct RecordStream<'a, S> {
    stream: Offset<&'a mut S>,
    state: State,
}

impl<'a, S> RecordStream<'a, S> {
    pub fn new(s: &'a mut S) -> Self {
        Self {
            stream: Offset {
                stream: s,
                offset: 0,
            },
            state: State::Pending,
        }
    }

    pub fn offset(&self) -> u64 {
        self.stream.offset
    }
}

impl<'a, S> Iterator for RecordStream<'a, S>
where
    S: Iterator<Item = u8>,
{
    type Item = Result<Record, Range<u64>>;

    fn next(&mut self) -> Option<Self::Item> {
        let stream = &mut self.stream;
        'main: loop {
            match &mut self.state {
                State::HeadC => {
                    let mut counts = [0; 5];
                    let mut current_count = 0;
                    let mut buf = [0; 8];

                    while current_count < counts.len() {
                        let err_start = stream.offset;
                        for b in &mut buf {
                            let Some(byte) = stream.next() else {
                                self.state = State::ErrStart(err_start);
                                continue 'main;
                            };
                            *b = byte;
                        }
                        let count = u64::from_le_bytes(buf);

                        counts[current_count] = count;
                        current_count += 1;
                    }

                    self.state = State::Pending;
                    return Some(Ok(Record::C(counts)));
                }
                State::HeadA => {
                    let mut buf = [0; 8];

                    let len = {
                        let err_start = stream.offset;
                        for b in &mut buf {
                            let Some(byte) = stream.next() else {
                                self.state = State::ErrStart(err_start);
                                continue 'main;
                            };
                            *b = byte;
                        }
                        u64::from_le_bytes(buf)
                    };

                    let mut addrs = Vec::with_capacity(len as _);
                    for _ in 0..len {
                        let err_start = stream.offset;
                        for b in &mut buf {
                            let Some(byte) = stream.next() else {
                                self.state = State::ErrStart(err_start);
                                continue 'main;
                            };
                            *b = byte;
                        }
                        let addr = u64::from_le_bytes(buf);
                        addrs.push(addr);
                    }

                    self.state = State::Pending;
                    return Some(Ok(Record::A(addrs.into_boxed_slice())));
                }
                State::HeadE => {
                    let offset = {
                        let err_start = stream.offset;
                        let mut buf = [0; 8];
                        for b in &mut buf {
                            let Some(byte) = stream.next() else {
                                self.state = State::ErrStart(err_start);
                                continue 'main;
                            };
                            *b = byte;
                        }
                        u64::from_le_bytes(buf)
                    };

                    let len = {
                        let err_start = stream.offset;
                        let mut buf = [0; 2];
                        for b in &mut buf {
                            let Some(byte) = stream.next() else {
                                self.state = State::ErrStart(err_start);
                                continue 'main;
                            };
                            *b = byte;
                        }
                        u16::from_le_bytes(buf)
                    };

                    let mut path = Vec::with_capacity(len as _);
                    let err_start = stream.offset;
                    for _ in 0..len {
                        let Some(byte) = stream.next() else {
                            self.state = State::ErrStart(err_start);
                            continue 'main;
                        };
                        path.push(byte);
                    }
                    let path = PathBuf::from(OsString::from_vec(path));

                    self.state = State::Pending;
                    return Some(Ok(Record::E(offset, path)));
                }
                State::Pending => {
                    self.state = match stream.next()? {
                        b'c' => State::HeadC,
                        b'a' => State::HeadA,
                        b'e' => State::HeadE,
                        _ => State::ErrStart(stream.offset - 1),
                    };
                }
                State::ErrStart(err_start) => {
                    let err_start = *err_start;
                    let Some(b) = stream.next() else {
                        // EOF
                        self.state = State::Pending;
                        return Some(Err(err_start..stream.offset));
                    };
                    match b {
                        b'c' => self.state = State::HeadC,
                        b'a' => self.state = State::HeadA,
                        b'e' => self.state = State::HeadE,
                        _ => continue,
                    };
                    return Some(Err(err_start..stream.offset));
                }
            }
        }
    }
}
