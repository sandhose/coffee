//! AES-128 block encryption on the AES accelerator, through esp-hal's AES
//! work queue.

extern crate alloc;

use aes_gcm::aes::cipher::consts::{U8, U16};
use aes_gcm::aes::cipher::inout::InOut;
use aes_gcm::aes::cipher::{
    Block, BlockBackend, BlockCipher, BlockClosure, BlockEncrypt, BlockSizeUser, Key, KeyInit,
    KeySizeUser, ParBlocks, ParBlocksSizeUser,
};
use esp_hal::aes::cipher_modes::Ecb;
use esp_hal::aes::{AesBackend, AesContext, AesWorkQueueDriver, Operation};
use esp_hal::peripherals::AES;
use static_cell::StaticCell;

const BLOCK_LEN: usize = 16;

static BACKEND: StaticCell<AesBackend<'static>> = StaticCell::new();
static DRIVER: StaticCell<AesWorkQueueDriver<'static, 'static>> = StaticCell::new();

/// Starts the work queue every [`Aes128`] posts to, for the rest of the
/// program.
///
/// Call once, before anything encrypts: until the queue has a driver, a
/// posted operation never completes and `wait_blocking` spins forever.
pub fn start(aes: AES<'static>) {
    DRIVER.init(BACKEND.init(AesBackend::new(aes)).start());
}

/// AES-128 block encryption on the accelerator, under `soft::Aes128`'s
/// contract.
///
/// Holds only the key, so it needs no access to the peripheral. Each call
/// posts one ECB operation of up to eight blocks, which the queue runs to
/// completion with interrupts masked before the call returns; the key stays
/// in the peripheral's key registers until the next operation overwrites it.
#[derive(Clone)]
pub struct Aes128 {
    key: [u8; BLOCK_LEN],
}

impl Drop for Aes128 {
    fn drop(&mut self) {
        // SAFETY: `self.key` is a valid, aligned `[u8; 16]`; the volatile
        // write keeps the zeroing from being elided as a dead store.
        unsafe { core::ptr::write_volatile(&mut self.key, [0; BLOCK_LEN]) };
    }
}

impl KeySizeUser for Aes128 {
    type KeySize = U16;
}

impl KeyInit for Aes128 {
    fn new(key: &Key<Self>) -> Self {
        Self { key: (*key).into() }
    }
}

impl BlockSizeUser for Aes128 {
    type BlockSize = U16;
}

impl BlockCipher for Aes128 {}

impl BlockEncrypt for Aes128 {
    fn encrypt_with_backend(&self, f: impl BlockClosure<BlockSize = U16>) {
        f.call(&mut Backend(&self.key));
    }
}

struct Backend<'a>(&'a [u8; BLOCK_LEN]);

impl BlockSizeUser for Backend<'_> {
    type BlockSize = U16;
}

impl ParBlocksSizeUser for Backend<'_> {
    type ParBlocksSize = U8;
}

impl BlockBackend for Backend<'_> {
    fn proc_block(&mut self, mut block: InOut<'_, '_, Block<Self>>) {
        let mut buf = block.clone_in();
        encrypt_in_place(self.0, &mut buf);
        *block.get_out() = buf;
    }

    fn proc_par_blocks(&mut self, mut blocks: InOut<'_, '_, ParBlocks<Self>>) {
        let mut buf = [[0u8; BLOCK_LEN]; 8];
        for (to, from) in buf.iter_mut().zip(blocks.get_in().iter()) {
            to.copy_from_slice(from);
        }
        encrypt_in_place(self.0, buf.as_flattened_mut());
        for (to, from) in blocks.get_out().iter_mut().zip(&buf) {
            to.copy_from_slice(from);
        }
    }
}

/// Encrypts `data`, a whole number of blocks, in ECB mode under `key`.
fn encrypt_in_place(key: &[u8; BLOCK_LEN], data: &mut [u8]) {
    let mut ctx = AesContext::new(Ecb, Operation::Encrypt, *key);
    ctx.process_in_place(data)
        .expect("ECB input is whole blocks")
        .wait_blocking();
}

/// Compares [`Aes128`] with `soft::Aes128` on fixed keys and through
/// AES-128-GCM, and times sealing 1 KiB on each, logging the result.
pub fn selftest() {
    use aes_gcm::aead::AeadInPlace;
    use aes_gcm::aead::generic_array::GenericArray;
    use aes_gcm::{AesGcm, Nonce};
    use alloc::vec::Vec;
    use esp_hal::time::Instant;

    use super::report::{self, Backend, Primitive};
    use crate::push::tls::soft;

    type U12 = aes_gcm::aead::consts::U12;

    let mut blocks = true;

    // Nine blocks: one eight-block batch, then a single block.
    for seed in [0u8, 0x5a, 0xff] {
        let key = GenericArray::from([seed; BLOCK_LEN]);
        let mut hw = [GenericArray::from([0u8; BLOCK_LEN]); 9];
        for (i, block) in hw.iter_mut().enumerate() {
            block
                .iter_mut()
                .enumerate()
                .for_each(|(j, b)| *b = (i * 17 + j) as u8 ^ seed);
        }
        let mut sw = hw;
        Aes128::new(&key).encrypt_blocks(&mut hw);
        soft::Aes128::new(&key).encrypt_blocks(&mut sw);
        blocks &= hw == sw;
        let mut one = hw[0];
        let mut one_sw = hw[0];
        Aes128::new(&key).encrypt_block(&mut one);
        soft::Aes128::new(&key).encrypt_block(&mut one_sw);
        blocks &= one == one_sw;
    }

    let key = GenericArray::from(*b"coffee selftest!");
    let nonce = Nonce::<U12>::from(*b"twelve bytes");
    let aad = b"jura";
    let plaintext: Vec<u8> = (0..1024u32).map(|i| (i * 13 + 5) as u8).collect();

    let hw_gcm = AesGcm::<Aes128, U12>::new(&key);
    let mut hw_buf = plaintext.clone();
    let started = Instant::now();
    let hw_tag = hw_gcm.encrypt_in_place_detached(&nonce, aad, &mut hw_buf);
    let hw_us = started.elapsed().as_micros();

    let sw_gcm = AesGcm::<soft::Aes128, U12>::new(&key);
    let mut sw_buf = plaintext.clone();
    let started = Instant::now();
    let sw_tag = sw_gcm.encrypt_in_place_detached(&nonce, aad, &mut sw_buf);
    let sw_us = started.elapsed().as_micros();

    let mut gcm = hw_tag.is_ok() && hw_tag == sw_tag && hw_buf == sw_buf;
    if let Ok(tag) = hw_tag {
        gcm &= hw_gcm
            .decrypt_in_place_detached(&nonce, aad, &mut hw_buf, &tag)
            .is_ok()
            && hw_buf == plaintext;
    }

    report::record_pass(Primitive::Aes128, blocks);
    report::record_pass(Primitive::Aes128Gcm, gcm);
    report::record_micros(Primitive::Aes128Gcm, Backend::Hw, hw_us);
    report::record_micros(Primitive::Aes128Gcm, Backend::Soft, sw_us);

    defmt::info!(
        "crypto selftest: AES-128 {=str}; GCM seal of 1 KiB in {=u64} us on the accelerator, {=u64} us in software",
        if blocks && gcm { "pass" } else { "FAIL" },
        hw_us,
        sw_us
    );
}
