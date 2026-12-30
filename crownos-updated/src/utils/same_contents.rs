use std::path::Path;

use tokio::{
    fs::File,
    io::{self, AsyncReadExt},
};

const CHUNK_BYTES: usize = 64 * 1024;

/// Whether both files exist and hold the same bytes. It stops at the first
/// chunk that differs.
pub async fn same_contents(first: &Path, second: &Path) -> bool {
    compare(first, second).await.unwrap_or(false)
}

async fn compare(first: &Path, second: &Path) -> io::Result<bool> {
    let (mut first, mut second) = (File::open(first).await?, File::open(second).await?);
    let mut unread = first.metadata().await?.len();
    if unread != second.metadata().await?.len() {
        return Ok(false);
    }
    let (mut left, mut right) = (vec![0; CHUNK_BYTES], vec![0; CHUNK_BYTES]);
    while unread > 0 {
        let size = usize::try_from(unread).map_or(CHUNK_BYTES, |rest| rest.min(CHUNK_BYTES));
        first.read_exact(&mut left[..size]).await?;
        second.read_exact(&mut right[..size]).await?;
        if left[..size] != right[..size] {
            return Ok(false);
        }
        unread -= size as u64;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_equal_files_that_exist_are_the_same() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let (first, second) = (directory.path().join("a"), directory.path().join("b"));
        let mut bytes = vec![7; CHUNK_BYTES * 2 + 5];
        std::fs::write(&first, &bytes)?;
        assert!(!same_contents(&first, &second).await);
        std::fs::write(&second, &bytes)?;
        assert!(same_contents(&first, &second).await);
        if let Some(last) = bytes.last_mut() {
            *last = 8;
        }
        std::fs::write(&second, &bytes)?;
        assert!(!same_contents(&first, &second).await);
        bytes.pop();
        std::fs::write(&second, &bytes)?;
        assert!(!same_contents(&first, &second).await);
        Ok(())
    }
}
