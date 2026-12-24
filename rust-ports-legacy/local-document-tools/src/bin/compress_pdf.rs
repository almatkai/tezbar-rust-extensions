use lopdf::{Document, LoadOptions, Object};
use serde_json::{json, Value};
use std::ffi::{CStr, CString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use tezbar_extension_sdk::{self as sdk, BoxFuture, CoreResult, Extension, ExtensionContext};
use tokio::sync::Semaphore;
use wave11_local_document_tools::*;

const MAX_PDF: u64 = 32 * 1024 * 1024;
static COMPRESSOR: Semaphore = Semaphore::const_new(1);

fn has_signature(object: &Object) -> bool {
    match object {
        Object::Dictionary(dict) => {
            dict.has_type(b"Sig")
                || dict.has_type(b"DocTimeStamp")
                || dict.has(b"ByteRange") && dict.has(b"Contents")
                || dict.iter().any(|(_, value)| has_signature(value))
        }
        Object::Array(objects) => objects.iter().any(has_signature),
        _ => false,
    }
}

fn load_pdf(bytes: &[u8]) -> Result<Document, String> {
    Document::load_mem_with_options(
        bytes,
        LoadOptions {
            strict: true,
            max_decompressed_size: Some(MAX_PDF as usize),
            ..LoadOptions::default()
        },
    )
    .map_err(|e| format!("Could not read PDF: {e}"))
}

fn compress(bytes: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if !bytes.starts_with(b"%PDF-") {
        return Err("Choose a valid PDF document.".into());
    }
    let mut document = load_pdf(bytes)?;
    if document.is_encrypted() || document.encryption_state.is_some() {
        return Err("Encrypted PDFs are unsupported.".into());
    }
    if document.objects.values().any(has_signature) {
        return Err("Signed PDFs are unsupported because rewriting invalidates signatures.".into());
    }
    let pages = document.get_pages();
    if pages.is_empty() {
        return Err("The PDF contains no readable pages.".into());
    }
    document.compress();
    let mut output = Vec::new();
    document.save_to(&mut output).map_err(io_error)?;
    if output.len() >= bytes.len() {
        return Ok(None);
    }
    if load_pdf(&output)?.get_pages() != pages {
        return Err("The rewritten PDF has a different page tree.".into());
    }
    Ok(Some(output))
}

fn destination(source: &Path) -> Result<PathBuf, String> {
    let pdf = source
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"));
    if !pdf {
        return Err("Choose a file with a .pdf extension.".into());
    }
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or("Expected a Unicode PDF name.")?;
    let output = format!("{stem}-compressed.pdf");
    if output.len() > 255 {
        return Err("The compressed file name would be too long.".into());
    }
    Ok(source.with_file_name(output))
}

fn leaf(path: &Path) -> Result<CString, String> {
    CString::new(path.file_name().ok_or("Missing file name.")?.as_bytes())
        .map_err(|_| "Invalid file name.".into())
}

fn open_at(dir: &File, name: &CStr, flags: libc::c_int, mode: libc::mode_t) -> io::Result<File> {
    // name is a single leaf, and the returned descriptor belongs to this File.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            libc::c_int::from(mode),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn lookup(dir: &File, name: &CStr) -> io::Result<Option<libc::stat>> {
    let mut stat = MaybeUninit::uninit();
    if unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } == 0
    {
        return Ok(Some(unsafe { stat.assume_init() }));
    }
    let error = io::Error::last_os_error();
    if error.kind() == io::ErrorKind::NotFound {
        return Ok(None);
    }
    Err(error)
}

fn same_entry(stat: &libc::stat, metadata: &fs::Metadata) -> bool {
    (stat.st_dev as u64, stat.st_ino) == (metadata.dev(), metadata.ino())
}

fn same_file(stat: &libc::stat, metadata: &fs::Metadata) -> bool {
    same_entry(stat, metadata)
        && stat.st_mode & libc::S_IFMT == libc::S_IFREG
        && u32::from(stat.st_mode) == metadata.mode()
        && (stat.st_uid, stat.st_gid) == (metadata.uid(), metadata.gid())
        && u64::from(stat.st_nlink) == metadata.nlink()
        && stat.st_size as u64 == metadata.len()
        && (
            stat.st_mtime,
            stat.st_mtime_nsec,
            stat.st_ctime,
            stat.st_ctime_nsec,
        ) == (
            metadata.mtime(),
            metadata.mtime_nsec(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        )
}

fn require_new(parent: &File, name: &CStr) -> Result<(), String> {
    if lookup(parent, name).map_err(io_error)?.is_some() {
        return Err("The compressed file already exists.".into());
    }
    Ok(())
}

fn open_parent(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)
}

fn check_source(
    parent: &File,
    path: &Path,
    name: &CStr,
    input: &fs::Metadata,
) -> Result<(), String> {
    let retained = parent.metadata().map_err(io_error)?;
    let current = open_parent(path).and_then(|dir| dir.metadata());
    if !current
        .is_ok_and(|current| (current.dev(), current.ino()) == (retained.dev(), retained.ino()))
        || !fs::canonicalize(path).is_ok_and(|canonical| canonical == path)
        || !lookup(parent, name)
            .map_err(io_error)?
            .is_some_and(|stat| same_file(&stat, input))
    {
        return Err("The source PDF or its directory changed.".into());
    }
    Ok(())
}

const STAGED_LEAF: &CStr = c"document.pdf";

struct StagingDirectory<'a> {
    parent: &'a File,
    name: CString,
    dir: File,
}

impl<'a> StagingDirectory<'a> {
    fn create(parent: &'a File) -> Result<Self, String> {
        let mut nonce = 0u64;
        unsafe { libc::arc4random_buf((&mut nonce as *mut u64).cast(), size_of::<u64>()) };
        let name = CString::new(format!(".tezbar-pdf-{nonce:016x}")).unwrap();
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
            return Err(io_error(io::Error::last_os_error()));
        }
        let dir =
            open_at(parent, &name, libc::O_RDONLY | libc::O_DIRECTORY, 0).map_err(io_error)?;
        let metadata = dir.metadata().map_err(io_error)?;
        if metadata.mode() & 0o777 != 0o700 || metadata.uid() != unsafe { libc::geteuid() } {
            return Err("The PDF staging directory is no longer private.".into());
        }
        Ok(Self { parent, name, dir })
    }

    fn is_linked(&self) -> io::Result<bool> {
        let metadata = self.dir.metadata()?;
        Ok(lookup(self.parent, &self.name)?.is_some_and(|stat| same_entry(&stat, &metadata)))
    }
}

impl Drop for StagingDirectory<'_> {
    fn drop(&mut self) {
        if self.is_linked().unwrap_or(false) {
            // Remove only the empty directory we created. Leave replacement entries alone.
            unsafe {
                libc::unlinkat(
                    self.parent.as_raw_fd(),
                    self.name.as_ptr(),
                    libc::AT_REMOVEDIR,
                )
            };
        }
    }
}

struct StagedPdf<'a> {
    directory: &'a StagingDirectory<'a>,
    file: File,
}

impl<'a> StagedPdf<'a> {
    fn create(directory: &'a StagingDirectory<'a>, bytes: &[u8]) -> Result<Self, String> {
        let file = open_at(
            &directory.dir,
            STAGED_LEAF,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )
        .map_err(io_error)?;
        let mut staged = Self { directory, file };
        staged.file.write_all(bytes).map_err(io_error)?;
        staged.file.sync_all().map_err(io_error)?;
        Ok(staged)
    }

    fn publish(&self, name: &CStr, expected: &fs::Metadata) -> Result<(), String> {
        let dir = &self.directory.dir;
        let parent = self.directory.parent;
        if !self.directory.is_linked().map_err(io_error)?
            || !lookup(dir, STAGED_LEAF)
                .map_err(io_error)?
                .is_some_and(|stat| same_file(&stat, expected))
        {
            return Err("The staged PDF changed before publication.".into());
        }

        // Stage privately, then let the kernel refuse every occupied output leaf atomically.
        if unsafe {
            libc::renameatx_np(
                dir.as_raw_fd(),
                STAGED_LEAF.as_ptr(),
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::RENAME_EXCL,
            )
        } != 0
        {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::AlreadyExists {
                return Err("The compressed file already exists.".into());
            }
            return Err(format!(
                "Could not save compressed PDF without overwriting: {error}"
            ));
        }

        // Renaming can update ctime. Verify the published leaf against our still-open file.
        let published = self.file.metadata().map_err(io_error)?;
        if published.len() != expected.len()
            || published.mode() != expected.mode()
            || (published.uid(), published.gid(), published.nlink())
                != (expected.uid(), expected.gid(), expected.nlink())
            || (published.mtime(), published.mtime_nsec())
                != (expected.mtime(), expected.mtime_nsec())
            || !lookup(parent, name)
                .map_err(io_error)?
                .is_some_and(|stat| same_file(&stat, &published))
        {
            return Err("The published PDF changed before it could be verified.".into());
        }
        Ok(())
    }
}

impl Drop for StagedPdf<'_> {
    fn drop(&mut self) {
        let dir = &self.directory.dir;
        if let (Ok(metadata), Ok(Some(stat))) = (self.file.metadata(), lookup(dir, STAGED_LEAF)) {
            if same_entry(&stat, &metadata) {
                unsafe { libc::unlinkat(dir.as_raw_fd(), STAGED_LEAF.as_ptr(), 0) };
            }
        }
    }
}

fn form(message: &str) -> Value {
    sdk::view(
        "Compress PDF",
        node(
            "Form",
            json!({}),
            vec![
                picker("file", "Choose PDF", true, false, false),
                description(message),
            ],
        ),
        vec![action("compress", "Compress PDF", "submit-form")],
    )
}

async fn compress_file(
    ctx: &ExtensionContext,
    source: PathBuf,
) -> Result<Option<(PathBuf, u64, usize)>, String> {
    let output = destination(&source)?;
    let parent_path = source
        .parent()
        .ok_or("Missing PDF directory.")?
        .to_path_buf();
    let parent = open_parent(&parent_path).map_err(io_error)?;
    let source_leaf = leaf(&source)?;
    let output_leaf = leaf(&output)?;
    require_new(&parent, &output_leaf)?;
    let file =
        open_at(&parent, &source_leaf, libc::O_RDONLY | libc::O_NONBLOCK, 0).map_err(io_error)?;
    let input = file.metadata().map_err(io_error)?;
    if !input.is_file() {
        return Err("Choose a regular file.".into());
    }
    if input.len() > MAX_PDF {
        return Err("Choose a PDF no larger than 32 MiB.".into());
    }
    check_source(&parent, &parent_path, &source_leaf, &input)?;
    let output_name = output
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Missing output name.")?;
    if !confirm(
        ctx,
        "Compress PDF",
        &format!("Save {output_name} beside the selected PDF?"),
        "Compress",
        false,
    )
    .await?
    {
        return Err("Compression cancelled.".into());
    }
    let permit = COMPRESSOR
        .try_acquire()
        .map_err(|_| "A PDF is already being compressed.")?;
    let work = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let _permit = permit;
        let mut bytes = Vec::new();
        (&file)
            .take(MAX_PDF + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 > MAX_PDF {
            return Err("Choose a PDF no larger than 32 MiB.".into());
        }
        Ok((compress(&bytes)?, file))
    });
    // Keep the input descriptor alive through publication to prevent inode reuse.
    let (bytes, _input_file) = tokio::select! {
        biased;
        _ = ctx.cancelled() => return Err("Compression cancelled.".into()),
        result = work => result.map_err(|_| "PDF compression worker failed.")??,
    };
    check_source(&parent, &parent_path, &source_leaf, &input)?;
    let Some(bytes) = bytes else {
        return Ok(None);
    };
    require_new(&parent, &output_leaf)?;
    let directory = StagingDirectory::create(&parent)?;
    let staged = StagedPdf::create(&directory, &bytes)?;
    let expected = staged.file.metadata().map_err(io_error)?;
    cancellation_point(ctx).await?;
    publish_pdf(
        &parent,
        &parent_path,
        &source_leaf,
        &input,
        &output_leaf,
        &staged,
        &expected,
    )?;
    Ok(Some((output, input.len(), bytes.len())))
}

fn publish_pdf(
    parent: &File,
    parent_path: &Path,
    source: &CStr,
    input: &fs::Metadata,
    output: &CStr,
    staged: &StagedPdf<'_>,
    expected: &fs::Metadata,
) -> Result<(), String> {
    check_source(parent, parent_path, source, input)?;
    staged.publish(output, expected)?;
    // A concurrent move can make the displayed path stale even after an exclusive rename.
    check_source(parent, parent_path, source, input)
}

struct CompressPdf;

impl Extension for CompressPdf {
    fn id(&self) -> &'static str {
        "com.tezbar.native.compress-pdf"
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn commands(&self) -> &'static [&'static str] {
        &["index"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            let action_id = payload["actionId"].as_str().unwrap_or("");
            match (operation, action_id) {
                ("extension:run-command", _) | ("extension:invoke-action", "choose") => {
                    *state = json!({"screen":"form"});
                    Ok(form("Save a smaller copy beside the selected PDF. Maximum input size is 32 MiB."))
                }
                ("extension:invoke-action", "compress") if state["screen"] == "form" => {
                    let source = input_paths(&payload["formValues"]["file"], 1)?.remove(0);
                    let Some((output, before, after)) = compress_file(ctx, source).await? else {
                        return Ok(form("Lossless compression did not produce a smaller PDF."));
                    };
                    let name = output
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or("Invalid output name.")?;
                    let subtitle = format!("{before} → {after} bytes · {}", output.display());
                    let view = sdk::view(
                        "PDF Compressed",
                        node(
                            "List",
                            json!({}),
                            vec![row("output", name, &subtitle, &["reveal", "choose"])],
                        ),
                        vec![
                            action("reveal", "Reveal in Finder", "action"),
                            action("choose", "Compress Another PDF", "action"),
                        ],
                    );
                    *state = json!({"screen":"result","output":output,"view":view});
                    Ok(view)
                }
                ("extension:invoke-action", "reveal") if state["screen"] == "result" => {
                    let path = state["output"].as_str().ok_or("Missing PDF output.")?;
                    open_regular(Path::new(path))?;
                    ctx.host("host.shell.reveal", json!({"path":path})).await?;
                    Ok(state["view"].clone())
                }
                ("extension:invoke-action", _) => Err("PDF action expired.".into()),
                _ => Ok(sdk::unchanged()),
            }
        })
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), String> {
    tezbar_visible_replies::serve(CompressPdf).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::{dictionary, Stream};

    #[test]
    fn replaced_parent_after_staging_never_receives_the_compressed_copy() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().canonicalize().unwrap().join("selected");
        let moved = path.with_file_name("moved");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("input.pdf"), b"original source").unwrap();
        let parent = open_parent(&path).unwrap();
        let input = fs::metadata(path.join("input.pdf")).unwrap();
        let directory = StagingDirectory::create(&parent).unwrap();
        let staged = StagedPdf::create(&directory, b"compressed copy").unwrap();
        let expected = staged.file.metadata().unwrap();

        fs::rename(&path, &moved).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("input.pdf"), b"replacement source").unwrap();
        assert!(publish_pdf(
            &parent,
            &path,
            c"input.pdf",
            &input,
            c"output.pdf",
            &staged,
            &expected
        )
        .unwrap_err()
        .contains("directory changed"));
        drop(staged);
        drop(directory);

        assert_eq!(
            fs::read(path.join("input.pdf")).unwrap(),
            b"replacement source"
        );
        assert_eq!(
            fs::read(moved.join("input.pdf")).unwrap(),
            b"original source"
        );
        assert_eq!(fs::read_dir(path).unwrap().count(), 1);
        assert_eq!(fs::read_dir(moved).unwrap().count(), 1);
    }

    #[test]
    fn substituted_staging_leaf_is_neither_published_nor_removed() {
        let root = tempfile::tempdir().unwrap();
        let parent = open_parent(root.path()).unwrap();
        let directory = StagingDirectory::create(&parent).unwrap();
        let staged = StagedPdf::create(&directory, b"compressed copy").unwrap();
        let expected = staged.file.metadata().unwrap();
        let path = root.path().join(directory.name.to_str().unwrap());
        let staging_leaf = path.join(STAGED_LEAF.to_str().unwrap());
        let moved = path.join("moved.pdf");
        fs::rename(&staging_leaf, &moved).unwrap();
        fs::copy(&moved, &staging_leaf).unwrap();

        assert!(staged
            .publish(c"output.pdf", &expected)
            .unwrap_err()
            .contains("staged PDF changed"));
        drop(staged);
        drop(directory);

        assert!(!root.path().join("output.pdf").exists());
        assert_eq!(fs::read(moved).unwrap(), b"compressed copy");
        assert_eq!(fs::read(staging_leaf).unwrap(), b"compressed copy");
    }

    #[test]
    fn changed_staging_content_and_occupied_output_are_rejected() {
        let root = tempfile::tempdir().unwrap();
        let parent = open_parent(root.path()).unwrap();
        let directory = StagingDirectory::create(&parent).unwrap();
        let staged = StagedPdf::create(&directory, b"compressed copy").unwrap();
        let expected = staged.file.metadata().unwrap();
        let path = root
            .path()
            .join(directory.name.to_str().unwrap())
            .join(STAGED_LEAF.to_str().unwrap());
        // Keep the same inode and size. Fix the timestamp to avoid relying on clock resolution.
        fs::write(&path, b"substituted PDF").unwrap();
        File::open(&path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH)
            .unwrap();
        assert!(staged
            .publish(c"output.pdf", &expected)
            .unwrap_err()
            .contains("staged PDF changed"));
        assert!(!root.path().join("output.pdf").exists());

        let expected = staged.file.metadata().unwrap();
        fs::write(root.path().join("output.pdf"), b"keep me").unwrap();
        assert!(staged
            .publish(c"output.pdf", &expected)
            .unwrap_err()
            .contains("already exists"));
        assert_eq!(
            fs::read(root.path().join("output.pdf")).unwrap(),
            b"keep me"
        );
    }

    fn fixture(signed: bool) -> (Vec<u8>, Vec<u8>) {
        let mut document = Document::with_version("1.4");
        let pages = document.new_object_id();
        let content = b"q 1 0 0 1 0 0 cm Q\n".repeat(1000);
        let stream = document.add_object(Stream::new(dictionary! {}, content.clone()));
        let page = document.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "MediaBox" => vec![0.into(),0.into(),100.into(),100.into()],
            "Resources" => dictionary! {}, "Contents" => stream,
        });
        document.objects.insert(
            pages,
            dictionary! {"Type" => "Pages", "Count" => 1, "Kids" => vec![page.into()]}.into(),
        );
        let mut catalog = dictionary! {"Type" => "Catalog", "Pages" => pages};
        if signed {
            catalog.set(
                "Perms",
                dictionary! {"DocMDP" => dictionary! {"Type" => "Sig"}},
            );
        }
        let catalog = document.add_object(catalog);
        document.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        (bytes, content)
    }

    #[test]
    fn lossless_smaller_copy_preserves_page_content_stream() {
        let (input, content) = fixture(false);
        let output = compress(&input).unwrap().unwrap();
        assert!(output.len() * 3 < input.len());
        let doc = load_pdf(&output).unwrap();
        let page = doc.get_pages()[&1];
        let stream = doc.get_page_contents(page)[0];
        let decoded = doc
            .get_object(stream)
            .unwrap()
            .as_stream()
            .unwrap()
            .get_plain_content()
            .unwrap();
        assert_eq!(decoded.len(), content.len());
        assert!(decoded == content);
        assert!(compress(&output).unwrap().is_none());
    }

    #[test]
    fn protects_signed_documents_and_derives_a_distinct_output_for_uppercase_extension() {
        assert!(compress(&fixture(true).0).unwrap_err().contains("Signed"));
        assert!(compress(b"broken").is_err());
        assert_eq!(
            destination(Path::new("/tmp/Test.PDF")).unwrap(),
            Path::new("/tmp/Test-compressed.pdf")
        );
        assert!(destination(Path::new("/tmp/Test.txt")).is_err());
    }
}
