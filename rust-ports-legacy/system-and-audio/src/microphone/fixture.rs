use super::Input;

pub(super) struct Audio {
    level: u8,
}

impl Default for Audio {
    fn default() -> Self {
        Self { level: 67 }
    }
}

impl Audio {
    pub(super) fn read(&self) -> Result<Input, String> {
        Ok(Input {
            device: "fixture-input".into(),
            level: self.level,
        })
    }

    pub(super) fn set(&mut self, expected: &Input, level: u8) -> Result<(), String> {
        if self.read()? != *expected || level == 13 {
            return Err("Fixture did not acknowledge the change".into());
        }
        self.level = level;
        Ok(())
    }
}
