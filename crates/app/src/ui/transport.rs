//! Private, length-prefixed stdio pipes between the tray host and its UI.
//! The child reserves stdout for this protocol. Neither UI thread performs I/O.

use std::{
    io::{self, Read, Write},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender, bounded, select_biased};
use serde::{Serialize, de::DeserializeOwned};

const CAPACITY: usize = 64;
const MAX_FRAME: usize = 4 * 1024 * 1024;
const FINISH_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Debug)]
pub(super) struct Link<Tx, Rx> {
    pub(super) tx: Sender<Tx>,
    pub(super) rx: Receiver<Rx>,
    stop: Stop,
    done: Receiver<io::Result<()>>,
}

// Wake the writer on either Link drop or reader termination, even if a UI
// callback still holds a cloned tx. Never join a possibly blocked pipe reader.
#[derive(Debug)]
struct Stop(Sender<()>);

impl Drop for Stop {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

impl<Tx: Serialize + Send + 'static, Rx: DeserializeOwned + Send + 'static> Link<Tx, Rx> {
    pub(super) fn spawn(cmd: &mut Command) -> Result<(Child, Self)> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .context("Не удалось запустить интерфейс VOID")?;
        let link = (|| {
            let input = child.stdout.take().context("Нет входящего канала VOID")?;
            let output = child.stdin.take().context("Нет исходящего канала VOID")?;
            Self::start(input, output, || {})
        })();
        match link {
            Ok(link) => Ok((child, link)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
            }
        }
    }

    #[cfg(windows)]
    pub(super) fn connect() -> Result<Self> {
        use std::os::windows::io::{AsHandle, AsRawHandle};

        // GUI binaries have no console. Require explicit inherited handles,
        // and bypass the global line-buffered stdout lock during shutdown.
        fn pipe(handle: &(impl AsHandle + AsRawHandle)) -> Result<std::fs::File> {
            let raw = handle.as_raw_handle();
            anyhow::ensure!(
                !raw.is_null() && raw.addr() != usize::MAX,
                "Интерфейс VOID запускается из трея"
            );
            Ok(handle.as_handle().try_clone_to_owned()?.into())
        }
        Self::start(pipe(&io::stdin())?, pipe(&io::stdout())?, super::wake)
    }

    #[cfg(not(windows))]
    pub(super) fn connect() -> Result<Self> {
        Self::start(io::stdin(), io::stdout(), super::wake)
    }

    fn start(
        input: impl Read + Send + 'static,
        output: impl Write + Send + 'static,
        wake: fn(),
    ) -> Result<Self> {
        let (tx, queue) = bounded(CAPACITY);
        let (incoming, rx) = bounded(CAPACITY);
        let (stop, closed) = bounded(1);
        let (complete, done) = bounded(1);
        let reader_stop = Stop(stop.clone());
        let link = Self { tx, rx, stop: Stop(stop), done };

        // A broken write must also disconnect rx even if read_exact is stuck
        // waiting for its peer. Never hold this lock across I/O or send().
        let delivery = Arc::new(Mutex::new(Some(incoming)));
        let reader = Arc::clone(&delivery);
        thread::Builder::new().name("void-ipc-read".into()).spawn(move || {
            let _stop = reader_stop;
            let mut input = input;
            let mut bytes = Vec::new();
            // EOF, truncated or malformed input all end this private session.
            while let Ok(item) = read_frame(&mut input, &mut bytes) {
                let Some(sink) = reader.lock().ok().and_then(|s| s.clone()) else { break };
                if sink.send(item).is_err() {
                    break;
                }
                wake();
            }
            if let Ok(mut sink) = reader.lock() {
                sink.take();
            }
            wake();
        })?;
        thread::Builder::new().name("void-ipc-write".into()).spawn(move || {
            let result = write_queue(output, &queue, &closed);
            if result.is_err()
                && let Ok(mut sink) = delivery.lock()
            {
                sink.take();
            }
            if result.is_err() {
                wake();
            }
            let _ = complete.send(result);
        })?;
        Ok(link)
    }

    /// Flush accepted commands without waiting for the peer to close its pipe.
    pub(super) fn finish(self) -> Result<()> {
        drop(self.stop);
        self.done
            .recv_timeout(FINISH_TIMEOUT)
            .context("Не удалось дождаться отправки команд VOID")?
            .context("Не удалось отправить команды VOID")
    }
}

fn read_frame<T: DeserializeOwned>(input: &mut impl Read, bytes: &mut Vec<u8>) -> io::Result<T> {
    let mut prefix = [0; 4];
    input.read_exact(&mut prefix)?;
    let len = usize::try_from(u32::from_le_bytes(prefix)).map_err(io::Error::other)?;
    if !(1..=MAX_FRAME).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Недопустимый размер сообщения VOID",
        ));
    }
    bytes.resize(len, 0);
    input.read_exact(bytes)?;
    serde_json::from_slice(bytes).map_err(Into::into)
}

// Bound the allocation during serialization too. A rejected message must not
// leave a partial header or JSON body in the stream.
#[derive(Default)]
struct Frame(Vec<u8>);

impl Write for Frame {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > MAX_FRAME - self.0.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Слишком большое сообщение VOID",
            ));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn write_queue<T: Serialize>(
    mut output: impl Write,
    queue: &Receiver<T>,
    closed: &Receiver<()>,
) -> io::Result<()> {
    let mut bytes = Frame::default();
    let mut send = |item: T| -> io::Result<()> {
        bytes.0.clear();
        serde_json::to_writer(&mut bytes, &item)?;
        output.write_all(&u32::try_from(bytes.0.len()).map_err(io::Error::other)?.to_le_bytes())?;
        output.write_all(&bytes.0)?;
        output.flush()
    };
    loop {
        select_biased! {
            recv(closed) -> _ => break,
            recv(queue) -> item => match item {
                Ok(item) => send(item)?,
                Err(_) => break,
            },
        }
    }
    // A producer keeping a cloned sender alive cannot extend shutdown forever.
    for item in queue.try_iter().take(queue.len()) {
        send(item)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_directions_and_final_command_survive_shutdown() -> Result<()> {
        let (ui_input, host_output) = io::pipe()?;
        let (host_input, ui_output) = io::pipe()?;
        let host = Link::<String, u32>::start(host_input, host_output, || {})?;
        let ui = Link::<u32, String>::start(ui_input, ui_output, || {})?;
        host.tx.send("Оверлей".to_owned())?;
        assert_eq!(ui.rx.recv_timeout(FINISH_TIMEOUT)?, "Оверлей");
        let callback = ui.tx.clone();
        callback.send(42)?;
        ui.finish()?;
        assert_eq!(host.rx.recv_timeout(FINISH_TIMEOUT)?, 42);
        assert_eq!(
            host.rx.recv_timeout(FINISH_TIMEOUT),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
        host.finish()
    }

    #[test]
    fn failed_write_disconnects_ui_without_waiting_for_blocked_read() -> Result<()> {
        let (input, _held_open) = io::pipe()?;
        let (peer, output) = io::pipe()?;
        drop(peer);
        let ui = Link::<u32, u32>::start(input, output, || {})?;
        ui.tx.send(1)?;
        assert_eq!(
            ui.rx.recv_timeout(FINISH_TIMEOUT),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        );
        assert!(ui.finish().is_err());
        Ok(())
    }

    #[test]
    fn shutdown_flushes_queued_messages_in_order_with_sender_alive() -> Result<()> {
        let (tx, queue) = bounded(CAPACITY);
        let (stop, closed) = bounded(1);
        tx.send("Запись\nвключена")?;
        tx.send("Клип сохранён")?;
        stop.send(())?;
        let mut wire = Vec::new();
        write_queue(&mut wire, &queue, &closed)?;
        let mut input = wire.as_slice();
        let mut bytes = Vec::new();
        assert_eq!(read_frame::<String>(&mut input, &mut bytes)?, "Запись\nвключена");
        assert_eq!(read_frame::<String>(&mut input, &mut bytes)?, "Клип сохранён");
        assert!(input.is_empty());
        assert!(read_frame::<String>(&mut input, &mut bytes).is_err());
        Ok(())
    }

    #[test]
    fn invalid_lengths_truncation_and_invalid_json_fail_closed() {
        for mut data in [
            b"\x00\x00\x00\x00".as_slice(),
            b"\x01\x00\x40\x00",
            b"\x01\x00",
            b"\x02\x00\x00\x00A",
            b"\x01\x00\x00\x00?",
        ] {
            assert!(read_frame::<u32>(&mut data, &mut Vec::new()).is_err());
        }
    }

    #[test]
    fn oversized_output_does_not_write_even_a_prefix() -> Result<()> {
        let (tx, queue) = bounded(1);
        let (_stop, closed) = bounded(1);
        tx.send("x".repeat(MAX_FRAME))?;
        drop(tx);
        let mut wire = Vec::new();
        assert!(write_queue(&mut wire, &queue, &closed).is_err());
        assert!(wire.is_empty());
        Ok(())
    }
}
