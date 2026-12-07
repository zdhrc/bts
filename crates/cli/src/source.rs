//! The files of a shape, read from one file or from a directory.
use bts_lang::semantics::Source;
use std::{fs, io, path::Path};

/// The user files of one CLI input, in stable discovery order.
#[derive(Clone, Debug)]
pub struct Module(pub Vec<(String, String)>);

impl Module {
    pub fn single(name: String, text: String) -> Self {
        Self(vec![(name, text)])
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        let mut paths = Vec::new();
        if path.is_dir() {
            for entry in fs::read_dir(path)? {
                let file = entry?.path();
                if file.extension().is_some_and(|extension| extension == "bt") && file.is_file() {
                    paths.push(file);
                }
            }
            paths.sort();
            if paths.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the directory contains no .bt files",
                ));
            }
        } else {
            paths.push(path.to_owned());
        }
        let mut files = Vec::new();
        for path in paths {
            let text = fs::read_to_string(&path)
                .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
            files.push((path.display().to_string(), text));
        }
        Ok(Self(files))
    }

    pub fn files(&self) -> Vec<Source<'_>> {
        self.0.iter().map(|(name, text)| Source { name, text }).collect()
    }
}
