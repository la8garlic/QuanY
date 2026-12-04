use crate::format;
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub struct Launch {
    pub workspace: Option<PathBuf>,
    pub background: bool,
    pub paths: Vec<PathBuf>,
}

impl Launch {
    pub fn parse(mut args: impl Iterator<Item = OsString>, cwd: &Path) -> io::Result<Self> {
        let mut launch = Self::default();
        while let Some(arg) = args.next() {
            match arg.to_str() {
                Some("--workspace") if launch.workspace.is_none() => {
                    let directory = args.next().ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidInput, "--workspace DIRECTORY")
                    })?;
                    launch.workspace = Some(std::path::absolute(cwd.join(directory))?);
                }
                Some("--background") => launch.background = true,
                _ => {
                    let path = std::path::absolute(cwd.join(arg))?;
                    if !path.is_dir() && !format::is_supported_path(&path) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!(
                                "Expected a document or directory / 请选择文档或文件夹: {}",
                                path.display()
                            ),
                        ));
                    }
                    launch.paths.push(path);
                }
            }
        }
        Ok(launch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_relative_directories_and_documents_with_workspace_override() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        std::fs::create_dir(root.path().join("folder.md"))?;
        let launch = Launch::parse(
            [
                "--workspace",
                "data",
                "--background",
                "folder.md",
                "document.TxT",
                "notes.md",
            ]
            .into_iter()
            .map(OsString::from),
            root.path(),
        )?;
        assert!(launch.background);
        assert_eq!(launch.workspace, Some(root.path().join("data")));
        assert_eq!(
            launch.paths,
            [
                root.path().join("folder.md"),
                root.path().join("document.TxT"),
                root.path().join("notes.md")
            ]
        );
        // Markdown documents are supported; executables and PDFs are still refused.
        assert!(Launch::parse([OsString::from("file.md")].into_iter(), root.path()).is_ok());
        assert!(Launch::parse([OsString::from("file.exe")].into_iter(), root.path()).is_err());
        assert!(Launch::parse([OsString::from("file.pdf")].into_iter(), root.path()).is_err());
        Ok(())
    }
}
