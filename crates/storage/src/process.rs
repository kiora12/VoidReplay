// Module: void-storage::process
// Purpose: Bounded-timeout subprocess runner draining stdout concurrently to avoid pipe deadlocks.
// Key items: run_command.
// Notes: Reads stdout on a dedicated thread up to a hard 16 MiB cap, polls exit status against the timeout, and kills hung child processes.

use std::{
    io::Read,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::error::StorageError;

pub(super) const MAX_STDOUT_BYTES: u64 = 16 * 1024 * 1024;

pub fn run_command(cmd: &mut Command, timeout: Duration) -> Result<Vec<u8>, StorageError> {
    let mut child = cmd.stdout(Stdio::piped()).spawn()?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| StorageError::msg("Не удалось перехватить stdout процесса"))?;
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        let res = stdout.take(MAX_STDOUT_BYTES).read_to_end(&mut buf);
        res.map(|_| buf)
    });

    let start = Instant::now();
    let status = loop {
        if let Some(exit) = child.try_wait()? {
            break exit;
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(StorageError::msg("Истекло время проверки файла"));
        }
        thread::sleep(Duration::from_millis(25));
    };

    let output = reader
        .join()
        .map_err(|_| StorageError::msg("Поток чтения stdout завершился с ошибкой"))??;
    if !status.success() {
        return Err(StorageError::msg("Не удалось прочитать или обработать медиафайл"));
    }
    Ok(output)
}
