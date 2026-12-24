//! A flash dump in memory, behind the traits `sequential-storage` reads.

use core::convert::Infallible;

use coffee_core::layout::SECTOR_SIZE;
use embedded_storage_async::nor_flash::{ErrorType, MultiwriteNorFlash, NorFlash, ReadNorFlash};

/// The bytes of one ring's queue. `sequential-storage` only accesses the range
/// it is configured with, which is all of them.
pub struct Image(pub Vec<u8>);

impl ErrorType for Image {
    type Error = Infallible;
}

impl ReadNorFlash for Image {
    const READ_SIZE: usize = 4;

    async fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Infallible> {
        let at = offset as usize;
        bytes.copy_from_slice(&self.0[at..at + bytes.len()]);
        Ok(())
    }

    fn capacity(&self) -> usize {
        self.0.len()
    }
}

/// Iterating a ring may erase a half-erased page to repair it, which here only
/// changes the copy in memory.
impl NorFlash for Image {
    const WRITE_SIZE: usize = 4;
    const ERASE_SIZE: usize = SECTOR_SIZE as usize;

    async fn erase(&mut self, from: u32, to: u32) -> Result<(), Infallible> {
        self.0[from as usize..to as usize].fill(0xFF);
        Ok(())
    }

    async fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Infallible> {
        let at = offset as usize;
        // A write can only clear bits.
        for (stored, byte) in self.0[at..].iter_mut().zip(bytes) {
            *stored &= byte;
        }
        Ok(())
    }
}

impl MultiwriteNorFlash for Image {}
