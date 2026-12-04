//! Discord desktop RPC over a Windows named pipe.
use serde_json::{json, Value};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    ptr, thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::ERROR_NO_DATA,
    Storage::FileSystem::SECURITY_IDENTIFICATION,
    System::Pipes::{PeekNamedPipe, SetNamedPipeHandleState, PIPE_NOWAIT},
};

const LIMIT: usize = 64 * 1024;
const DEADLINE: Duration = Duration::from_millis(900);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Failure {
    Offline,
    Rejected,
    Protocol,
}

pub(super) struct Client {
    pipe: File,
    input: Vec<u8>,
    nonce: u64,
    owned: bool,
}

enum Expect<'a> {
    Idle,
    Ready,
    Nonce(&'a str),
}

impl Client {
    pub(super) fn open(path: &str, id: &str) -> Result<Self, Failure> {
        let pipe = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(path)
            .map_err(|_| Failure::Offline)?;
        // Nonblocking reads/writes bound shutdown even if the Discord client stops responding.
        if unsafe {
            SetNamedPipeHandleState(pipe.as_raw_handle(), &PIPE_NOWAIT, ptr::null(), ptr::null())
        } == 0
        {
            return Err(Failure::Protocol);
        }
        let mut client = Self {
            pipe,
            input: Vec::new(),
            nonce: 0,
            owned: false,
        };
        let handshake = json!({"v":1, "client_id":id}).to_string();
        client.send(0, handshake.as_bytes())?;
        client.receive(Expect::Ready)?;
        Ok(client)
    }

    fn send(&mut self, opcode: u32, body: &[u8]) -> Result<(), Failure> {
        if body.len() > LIMIT {
            return Err(Failure::Protocol);
        }
        let mut packet = Vec::with_capacity(8 + body.len());
        packet.extend(opcode.to_le_bytes());
        packet.extend((body.len() as u32).to_le_bytes());
        packet.extend(body);
        let deadline = Instant::now() + DEADLINE;
        let mut bytes = packet.as_slice();
        while !bytes.is_empty() {
            match self.pipe.write(bytes) {
                Ok(0) => {}
                Ok(written) => {
                    bytes = &bytes[written..];
                    continue;
                }
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => {}
                Err(_) => return Err(Failure::Offline),
            }
            if Instant::now() >= deadline {
                return Err(Failure::Offline);
            }
            thread::sleep(Duration::from_millis(12));
        }
        Ok(())
    }

    fn frame(&mut self) -> Result<Option<(u32, Vec<u8>)>, Failure> {
        let mut chunk = [0; 4096];
        loop {
            if self.input.len() >= 8 {
                let opcode = u32::from_le_bytes(self.input[..4].try_into().unwrap());
                let length = u32::from_le_bytes(self.input[4..8].try_into().unwrap()) as usize;
                if length > LIMIT {
                    return Err(Failure::Protocol);
                }
                if self.input.len() >= 8 + length {
                    let data = self.input[8..8 + length].to_vec();
                    self.input.drain(..8 + length);
                    return Ok(Some((opcode, data)));
                }
            }
            // File::read maps some empty Windows pipe reads to EOF. Peek distinguishes
            // an open, idle byte stream from a peer that has actually disconnected.
            let mut available = 0;
            if unsafe {
                PeekNamedPipe(
                    self.pipe.as_raw_handle(),
                    ptr::null_mut(),
                    0,
                    ptr::null_mut(),
                    &mut available,
                    ptr::null_mut(),
                )
            } == 0
            {
                return Err(Failure::Offline);
            }
            if available == 0 {
                return Ok(None);
            }
            let count = (available as usize).min(chunk.len());
            match self.pipe.read(&mut chunk[..count]) {
                Ok(0) => return Err(Failure::Offline),
                Ok(count) => self.input.extend_from_slice(&chunk[..count]),
                Err(e) if e.raw_os_error() == Some(ERROR_NO_DATA as i32) => return Ok(None),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(Failure::Offline),
            }
        }
    }

    fn receive(&mut self, expected: Expect<'_>) -> Result<(), Failure> {
        let deadline = Instant::now() + DEADLINE;
        while Instant::now() < deadline {
            let Some((opcode, bytes)) = self.frame()? else {
                if matches!(expected, Expect::Idle) {
                    return Ok(());
                }
                thread::sleep(Duration::from_millis(12));
                continue;
            };
            match opcode {
                3 => self.send(4, &bytes)?,
                4 => {}
                2 => {
                    return Err(if matches!(expected, Expect::Ready) {
                        Failure::Rejected
                    } else {
                        Failure::Offline
                    })
                }
                1 => {
                    let frame: Value =
                        serde_json::from_slice(&bytes).map_err(|_| Failure::Protocol)?;
                    if frame["evt"] == "ERROR" {
                        return Err(Failure::Rejected);
                    }
                    match expected {
                        Expect::Ready if frame["cmd"] == "DISPATCH" && frame["evt"] == "READY" => {
                            return Ok(())
                        }
                        Expect::Nonce(n)
                            if frame["cmd"] == "SET_ACTIVITY"
                                && frame["nonce"] == n
                                && frame["evt"].is_null() =>
                        {
                            return Ok(())
                        }
                        _ => {}
                    }
                }
                _ => return Err(Failure::Protocol),
            }
        }
        Err(Failure::Offline)
    }

    pub(super) fn poll(&mut self) -> Result<(), Failure> {
        self.receive(Expect::Idle)
    }

    pub(super) fn publish(&mut self, activity: Option<&Value>) -> Result<(), Failure> {
        if activity.is_none() && !self.owned {
            return Ok(());
        }
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        let mut args = json!({"pid": std::process::id()});
        if let Some(value) = activity {
            args["activity"] = value.clone();
            self.owned = true;
        }
        // Discord's own RPC client clears the activity for this PID by omitting activity.
        self.send(
            1,
            json!({"cmd":"SET_ACTIVITY", "args":args, "nonce":nonce})
                .to_string()
                .as_bytes(),
        )?;
        self.receive(Expect::Nonce(&nonce))?;
        self.owned = activity.is_some();
        Ok(())
    }
}
