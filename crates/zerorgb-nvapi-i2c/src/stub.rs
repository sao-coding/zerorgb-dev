//! Non-Windows stub: same API, `NvApi::load` always fails with [`Error::Unsupported`].

use std::convert::Infallible;
use std::marker::PhantomData;

use crate::{Error, Gpu, I2cBus, Result};

pub struct NvApi {
    never: Infallible,
}

impl NvApi {
    pub fn load() -> Result<Self> {
        Err(Error::Unsupported)
    }
    pub fn gpus(&self) -> Result<Vec<Gpu>> {
        match self.never {}
    }
    pub fn device(&self, _gpu: &Gpu, _port: u8, _address: u8) -> Result<NvI2cDevice<'_>> {
        match self.never {}
    }
    pub fn write(
        &self,
        _gpu: &Gpu,
        _port: u8,
        _address: u8,
        _reg: Option<u8>,
        _data: &[u8],
    ) -> Result<()> {
        match self.never {}
    }
    pub fn read(
        &self,
        _gpu: &Gpu,
        _port: u8,
        _address: u8,
        _reg: Option<u8>,
        _buf: &mut [u8],
    ) -> Result<()> {
        match self.never {}
    }
}

pub struct NvI2cDevice<'a> {
    never: Infallible,
    _api: PhantomData<&'a NvApi>,
}

impl NvI2cDevice<'_> {
    pub fn port(&self) -> u8 {
        match self.never {}
    }
    pub fn address(&self) -> u8 {
        match self.never {}
    }
}

impl I2cBus for NvI2cDevice<'_> {
    fn i2c_write(&mut self, _reg: Option<u8>, _data: &[u8]) -> Result<()> {
        match self.never {}
    }
    fn i2c_read(&mut self, _reg: Option<u8>, _buf: &mut [u8]) -> Result<()> {
        match self.never {}
    }
}
