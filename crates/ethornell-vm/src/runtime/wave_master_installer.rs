//! Build 265.5 installation from extracted local volumes.

use crate::runtime::user_files::resolve_existing_path_case_insensitive;
use crate::WaveMasterInstallRequest;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(super) const STATE_DIRECTORY: &str = ".ethornell-install";
pub(super) const MARKER_DIRECTORY: &str = "markers";
const MEDIA_DIRECTORY: &str = "media";
const MANIFEST: &str = "uninst.lst";

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn relative_path(name: &str) -> io::Result<PathBuf> {
    let normalized = name.replace('\\', "/");
    let path = Path::new(&normalized);
    if normalized.is_empty()
        || normalized.contains([':', '\0', '\r', '\n'])
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(invalid(format!("Invalid installer file name {name:?}")));
    }
    Ok(path.components().map(|part| part.as_os_str()).collect())
}

fn filename(name: &str) -> io::Result<PathBuf> {
    let path = relative_path(name)?;
    if path.components().count() != 1 {
        return Err(invalid(format!("Invalid installer marker name {name:?}")));
    }
    Ok(path)
}

fn existing_file(root: &Path, relative: &Path) -> Option<PathBuf> {
    let found = resolve_existing_path_case_insensitive(root, relative)?
        .canonicalize()
        .ok()?;
    (found.starts_with(root) && found.is_file()).then_some(found)
}

fn directory(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let mut current = root.to_path_buf();
    for part in path.components() {
        let Component::Normal(name) = part else {
            return Err(invalid("Installer directory is not relative"));
        };
        let next = matching_path(&current, Path::new(name))?;
        match fs::create_dir(&next) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&next)?.is_dir() {
                    return Err(invalid(format!(
                        "Installer directory is not a directory: {}",
                        next.display()
                    )));
                }
            }
            Err(error) => return Err(error),
        }
        current = next;
    }
    Ok(current)
}

fn matching_path(root: &Path, name: &Path) -> io::Result<PathBuf> {
    let path = root.join(name);
    match fs::symlink_metadata(&path) {
        Ok(_) => Ok(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Ok(resolve_existing_path_case_insensitive(root, name).unwrap_or(path))
        }
        Err(error) => Err(error),
    }
}

struct InstallSources {
    files: BTreeMap<PathBuf, PathBuf>,
    volumes: BTreeMap<PathBuf, PathBuf>,
}

fn local_volume_directories(parent: &Path) -> Vec<PathBuf> {
    let mut directories: Vec<_> = fs::read_dir(parent)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| {
            entry.file_name() != STATE_DIRECTORY
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .map(|entry| entry.path())
        .collect();
    directories.sort();
    directories
}

fn plan_sources(source: &Path, request: &WaveMasterInstallRequest) -> io::Result<InstallSources> {
    let children = local_volume_directories(source);
    let mut siblings = None;
    let mut volume_roots = BTreeMap::new();
    let mut files = BTreeMap::new();
    let mut names = BTreeSet::new();
    for volume in &request.volumes {
        let marker = filename(&volume.marker)?;
        let paths = volume
            .files
            .iter()
            .map(|name| relative_path(name))
            .collect::<io::Result<Vec<_>>>()?;
        let find_files = |root: &Path| {
            paths
                .iter()
                .map(|path| existing_file(root, path))
                .collect::<Option<Vec<_>>>()
        };
        let find_volume = |root: &Path| {
            existing_file(root, &marker)?;
            Some((root.to_path_buf(), find_files(root)?))
        };
        let merged = || find_files(source).map(|found| (source.to_path_buf(), found));
        let found = std::iter::once(source)
            .chain(children.iter().map(PathBuf::as_path))
            .find_map(find_volume)
            .or_else(|| if paths.is_empty() { None } else { merged() })
            .or_else(|| {
                let parent = source.parent()?;
                siblings
                    .get_or_insert_with(|| local_volume_directories(parent))
                    .iter()
                    .filter(|root| root.as_path() != source)
                    .find_map(|root| find_volume(root))
            })
            .or_else(merged);
        let Some((root, found)) = found else {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "No local directory contains the files for {} ({})",
                    volume.marker, volume.prompt,
                ),
            ));
        };
        // Even a volume with no selected files can supply assets during play.
        volume_roots.insert(marker, root);
        for (path, original) in paths.into_iter().zip(found) {
            let key = path.to_string_lossy().to_ascii_lowercase();
            if key == MANIFEST
                || path
                    .iter()
                    .next()
                    .is_some_and(|part| part.eq_ignore_ascii_case(STATE_DIRECTORY))
                || !names.insert(key)
            {
                return Err(invalid(format!(
                    "Conflicting installer path {}",
                    path.display()
                )));
            }
            files.insert(path, original);
        }
    }
    Ok(InstallSources {
        files,
        volumes: volume_roots,
    })
}

fn lock_state(state: &Path) -> io::Result<File> {
    let path = state.join("install.lock");
    if let Ok(metadata) = fs::symlink_metadata(&path)
        && !metadata.is_file()
    {
        return Err(invalid("Installer lock path is not a regular file"));
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.lock()?;
    Ok(file)
}

struct Stage {
    root: PathBuf,
    preserve: bool,
}

impl Stage {
    fn new(parent: &Path) -> io::Result<Self> {
        static SERIAL: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = SERIAL.fetch_add(1, Ordering::Relaxed);
            let root = parent.join(format!("stage-{}-{id}", std::process::id()));
            match fs::create_dir(&root) {
                Ok(()) => {
                    return Ok(Self {
                        root,
                        preserve: false,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if !self.preserve {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

struct Update {
    staged: PathBuf,
    target: PathBuf,
    backup: PathBuf,
    has_backup: bool,
    published: bool,
}

fn stage_update(stage: &Stage, updates: &mut Vec<Update>, target: PathBuf) -> io::Result<PathBuf> {
    match fs::symlink_metadata(&target) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(invalid(format!(
                "Installer target is not a regular file: {}",
                target.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let index = updates.len();
    let staged = stage.root.join(format!("file-{index}"));
    updates.push(Update {
        staged: staged.clone(),
        target,
        backup: stage.root.join(format!("backup-{index}")),
        has_backup: false,
        published: false,
    });
    Ok(staged)
}

fn publish(updates: &mut [Update], stages: &mut [&mut Stage]) -> io::Result<()> {
    let result = updates.iter_mut().try_for_each(|update| {
        match fs::rename(&update.target, &update.backup) {
            Ok(()) => update.has_backup = true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        fs::rename(&update.staged, &update.target)?;
        update.published = true;
        Ok(())
    });
    if result.is_err() {
        for update in updates.iter().rev() {
            let restored = if update.has_backup {
                fs::rename(&update.backup, &update.target)
            } else if update.published {
                fs::remove_file(&update.target)
            } else {
                Ok(())
            };
            if let Err(error) = restored {
                for stage in stages.iter_mut() {
                    stage.preserve = true;
                }
                tracing::error!(path = %update.target.display(), %error, "Could not restore installer file");
            }
        }
    }
    result
}

fn write_manifest(
    staged: &Path,
    previous: &Path,
    files: &[String],
    save_slots: u32,
) -> io::Result<()> {
    let previous = match fs::read(previous) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    let mut entries = BTreeSet::new();
    let mut writer = BufWriter::new(File::create(staged)?);
    for line in previous.split(|&byte| byte == b'\n' || byte == 0) {
        if !line.is_empty() && entries.insert(line.to_vec()) {
            writer.write_all(line)?;
            writer.write_all(b"\n")?;
        }
    }
    for line in [MANIFEST, "@BGI.gdb"]
        .into_iter()
        .map(str::to_owned)
        .chain((0..save_slots).map(|slot| format!("@Bgi{slot:04}.cad")))
        .chain(files.iter().cloned())
    {
        let bytes = super::native_system::encode_native_text(&line);
        if !entries.contains(bytes.as_slice()) {
            writer.write_all(&bytes)?;
            writer.write_all(b"\n")?;
            entries.insert(bytes);
        }
    }
    writer.write_all(b"\0")?;
    writer.flush()
}

pub(super) fn install(
    source: &Path,
    destination: &Path,
    request: &WaveMasterInstallRequest,
) -> io::Result<()> {
    let source = source.canonicalize()?;
    let path_file = filename(&request.path_file)?;
    let plan = plan_sources(&source, request)?;

    fs::create_dir_all(destination)?;
    let destination = destination.canonicalize()?;
    let source_state = directory(&source, Path::new(STATE_DIRECTORY))?;
    let destination_state = directory(&destination, Path::new(STATE_DIRECTORY))?;
    let lock_paths = BTreeSet::from([source_state.as_path(), destination_state.as_path()]);
    let _locks = lock_paths
        .into_iter()
        .map(lock_state)
        .collect::<io::Result<Vec<_>>>()?;
    let mut content = Stage::new(&destination_state)?;
    let mut registration = Stage::new(&source_state)?;
    let mut updates = Vec::new();
    let mut manifest_files = Vec::new();
    for (relative, original) in plan.files {
        let parent = directory(
            &destination,
            relative.parent().unwrap_or_else(|| Path::new("")),
        )?;
        let target = matching_path(
            &parent,
            Path::new(relative.file_name().expect("relative file name")),
        )?;
        manifest_files.push(
            target
                .strip_prefix(&destination)
                .expect("file below destination")
                .to_string_lossy()
                .replace(std::path::MAIN_SEPARATOR, "\\"),
        );
        if target != original {
            fs::copy(&original, stage_update(&content, &mut updates, target)?)?;
        }
    }

    let manifest = matching_path(&destination, Path::new(MANIFEST))?;
    let staged_manifest = stage_update(&content, &mut updates, manifest.clone())?;
    write_manifest(
        &staged_manifest,
        &manifest,
        &manifest_files,
        request.save_slots,
    )?;

    let media = directory(&destination_state, Path::new(MEDIA_DIRECTORY))?;
    for (marker, root) in plan.volumes {
        let target = matching_path(&media, &marker)?;
        fs::write(
            stage_update(&content, &mut updates, target)?,
            root.to_string_lossy().as_bytes(),
        )?;
    }

    // Publish the installation marker last. F8 reads it on the next launch.
    let markers = directory(&source_state, Path::new(MARKER_DIRECTORY))?;
    let marker = matching_path(&markers, &path_file)?;
    let guest_directory = request.destination.trim_end_matches(['/', '\\']);
    let mut bytes = super::native_system::encode_native_text(guest_directory);
    bytes.extend_from_slice(b"\\\0");
    fs::write(stage_update(&registration, &mut updates, marker)?, bytes)?;
    publish(&mut updates, &mut [&mut content, &mut registration])
}

pub(super) fn read_marker(game: &Path, name: &str) -> Option<Vec<u8>> {
    let game = game.canonicalize().ok()?;
    let path = Path::new(STATE_DIRECTORY)
        .join(MARKER_DIRECTORY)
        .join(filename(name).ok()?);
    fs::read(existing_file(&game, &path)?).ok()
}

pub(super) fn find_media(game: &Path, marker: &str) -> Option<PathBuf> {
    let game = game.canonicalize().ok()?;
    let marker = filename(marker).ok()?;
    let path = Path::new(STATE_DIRECTORY)
        .join(MEDIA_DIRECTORY)
        .join(&marker);
    let root = PathBuf::from(fs::read_to_string(existing_file(&game, &path)?).ok()?);
    root.is_dir().then_some(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::RuntimeTraceApi;
    use crate::archive::ResourceManager;
    use crate::{NativeAbiProfile, Value, Vm};

    fn write_cells(vm: &mut Vm, address: usize, cells: &[u32]) {
        for (index, value) in cells.iter().enumerate() {
            let start = address + index * 4;
            vm.memory[start..start + 4].copy_from_slice(&value.to_le_bytes());
        }
    }

    fn open_session(root: &Path) -> Box<RuntimeTraceApi> {
        let mut api = Box::new(RuntimeTraceApi::new(ResourceManager::open_game(root).unwrap()));
        api.native_abi = NativeAbiProfile::WaveMaster.into();
        api
    }

    #[test]
    fn wave_master_installer_dispatch_copies_local_volumes_and_reopens_media() {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let release = temp.root.join("release");
        let source = release.join("First disc");
        let dest = temp.root.join("installed");
        let second = release.join("Second disc");
        fs::create_dir_all(source.join("Data")).unwrap();
        fs::create_dir_all(&second).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(source.join("PlatinumDisc1"), b"").unwrap();
        fs::write(second.join("PlatinumDisc2"), b"").unwrap();
        fs::write(source.join("Data/Intro.bin"), b"intro").unwrap();
        fs::write(second.join("Scene.bin"), b"scene").unwrap();
        fs::write(dest.join("local.txt"), b"keep").unwrap();
        // A mono PCM sample containing silence. Loading it never starts playback.
        let voice = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
        let mut archive = b"BURIKO ARC20".to_vec();
        archive.extend_from_slice(&1u32.to_le_bytes());
        let mut name = [0; 0x60];
        name[..7].copy_from_slice(b"line.bw");
        archive.extend_from_slice(&name);
        archive.extend_from_slice(&0u32.to_le_bytes());
        archive.extend_from_slice(&(voice.len() as u32).to_le_bytes());
        archive.extend_from_slice(&[0; 24]);
        archive.extend_from_slice(voice);
        fs::write(second.join("voice.arc"), archive).unwrap();

        let api = &mut *open_session(&source);
        let mut vm = Vm::new();
        vm.set_native_abi_profile(NativeAbiProfile::WaveMaster);
        let program = crate::script::parse_bp_program_profile(
            None,
            &[
                0x80, 0xf2, 0x80, 0xf8, 0x80, 0xf9, 0x80, 0x3f, 0x80, 0x30, 0x80, 0x32, 0xa0, 0x20,
            ],
            NativeAbiProfile::WaveMaster,
        );

        let names = [
            "data\\intro.bin",
            "scene.bin",
            "PlatinumDisc1",
            "PlatinumDisc2",
            "First local volume",
            "Second local volume",
        ];
        for (index, name) in names.iter().enumerate() {
            let address = 0x3100 + index * 0x40;
            vm.memory[address..address + name.len()].copy_from_slice(name.as_bytes());
        }
        write_cells(&mut vm, 0x3000, &[0x3100, 0x3140, 0]);
        write_cells(&mut vm, 0x3010, &[1, 1]);
        write_cells(&mut vm, 0x3020, &[0x3180, 0x31c0]);
        write_cells(&mut vm, 0x3030, &[0x3200, 0x3240]);
        let args = vec![
            Value::Int(77),
            Value::Str(dest.to_str().unwrap().into()),
            Value::Ptr(0x3000),
            Value::Int(2),
            Value::Ptr(0x3010),
            Value::Ptr(0x3020),
            Value::Ptr(0x3030),
            Value::Int(2),
            Value::Str("Platinum Wind".into()),
            Value::Str("pwuninst.exe".into()),
            Value::Str("pwuninst.inf".into()),
            Value::Str("First local volume".into()),
        ];
        vm.stack = args.clone();
        vm.dispatch(&program.instructions[0], api).unwrap();
        assert_eq!(vm.stack, [Value::Int(77), Value::Int(1)]);
        assert_eq!(fs::read(dest.join("data/intro.bin")).unwrap(), b"intro");
        assert_eq!(fs::read(dest.join("scene.bin")).unwrap(), b"scene");
        assert_eq!(fs::read(dest.join("local.txt")).unwrap(), b"keep");
        assert!(!dest.join("voice.arc").exists());
        let manifest = fs::read(dest.join(MANIFEST)).unwrap();
        assert!(
            manifest
                .windows(b"@Bgi0001.cad\n".len())
                .any(|s| s == b"@Bgi0001.cad\n")
        );
        assert_eq!(manifest.last(), Some(&0));

        // Reopen the launch source as a new session and recover its marker.
        let launcher = &mut *open_session(&source);
        vm.stack = vec![Value::Ptr(0x3300), Value::Str("pwuninst.inf".into())];
        vm.dispatch(&program.instructions[1], launcher)
            .unwrap();
        assert_eq!(vm.stack, [Value::Int(1)]);
        assert_eq!(
            &vm.memory[0x3300..0x3300 + dest.as_os_str().len()],
            dest.as_os_str().as_encoded_bytes()
        );
        vm.stack = vec![Value::Int(77), Value::Ptr(0x3500)];
        vm.dispatch(&program.instructions[2], launcher)
            .unwrap();
        assert_eq!(vm.stack, [Value::Int(77)]);
        vm.stack = vec![Value::Ptr(0x3500), Value::Str("pwuninst.inf".into())];
        vm.dispatch(&program.instructions[5], launcher)
            .unwrap();
        assert_eq!(vm.stack, [Value::Int(1)]);
        assert!(read_marker(&source, "pwuninst.inf").is_none());

        // Installed games can open the omitted media as a secondary local
        // archive after Sys80:3F associates the native marker with its folder.
        let installed = &mut *open_session(&dest);
        vm.stack = ["PlatinumDisc2", "Platinum Wind", "Second volume"]
            .map(|value| Value::Str(value.into()))
            .to_vec();
        vm.dispatch(&program.instructions[3], installed)
            .unwrap();
        assert_eq!(vm.stack, [Value::Int(1)]);
        vm.stack = vec![
            Value::Ptr(0x3700),
            Value::Str("voice.arc".into()),
            Value::Str("line.bw".into()),
        ];
        vm.dispatch(&program.instructions[4], installed)
            .unwrap();
        assert_eq!(vm.stack, [Value::Int(voice.len() as i32)]);
        assert_eq!(&vm.memory[0x3700..0x3700 + voice.len()], voice);
        vm.stack = vec![
            Value::Int(0),
            Value::Str("voice.arc".into()),
            Value::Str("line.bw".into()),
        ];
        vm.dispatch(&program.instructions[6], installed)
            .unwrap();
        assert!(vm.stack.is_empty());
        assert_eq!(installed.sound_slots[&0].asset.bytes, voice);

        // A required source missing on retry leaves the installed files alone.
        fs::remove_file(second.join("Scene.bin")).unwrap();
        fs::write(source.join("Data/Intro.bin"), b"changed").unwrap();
        vm.stack = args;
        vm.dispatch(&program.instructions[0], api).unwrap();
        assert_eq!(vm.stack, [Value::Int(77), Value::Int(0)]);
        assert_eq!(fs::read(dest.join("data/intro.bin")).unwrap(), b"intro");
        assert_eq!(fs::read(dest.join("scene.bin")).unwrap(), b"scene");
    }

    #[test]
    fn wave_master_installer_accepts_a_merged_directory_without_markers() {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let source = temp.root.join("merged");
        let dest = temp.root.join("installed");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("intro.bin"), b"first volume").unwrap();
        fs::write(source.join("scene.bin"), b"second volume").unwrap();
        let request = WaveMasterInstallRequest {
            destination: dest.to_str().unwrap().into(),
            volumes: [("Disc1", "intro.bin"), ("Disc2", "scene.bin")]
                .into_iter()
                .map(|(marker, file)| crate::WaveMasterInstallVolume {
                    marker: marker.into(),
                    prompt: String::new(),
                    files: vec![file.into()],
                })
                .collect(),
            save_slots: 1,
            product: "Merged source".into(),
            path_file: "game.inf".into(),
        };
        install(&source, &dest, &request).unwrap();
        let initial_manifest = fs::read(dest.join(MANIFEST)).unwrap();
        assert_eq!(fs::read(dest.join("intro.bin")).unwrap(), b"first volume");
        assert_eq!(fs::read(dest.join("scene.bin")).unwrap(), b"second volume");
        assert_eq!(
            find_media(&dest, "Disc2"),
            Some(source.canonicalize().unwrap())
        );
        fs::write(dest.join("Bgi0000.cad"), b"user save").unwrap();
        fs::write(source.join("scene.bin"), b"updated").unwrap();
        install(&source, &dest, &request).unwrap();
        assert_eq!(fs::read(dest.join("scene.bin")).unwrap(), b"updated");
        assert_eq!(fs::read(dest.join("Bgi0000.cad")).unwrap(), b"user save");
        assert_eq!(fs::read(dest.join(MANIFEST)).unwrap(), initial_manifest);
    }

    #[test]
    fn wave_master_installer_keeps_payloads_and_markers_relative() {
        for path in ["../other", "/other", r"dir\..\other", r"C:\other"] {
            assert!(relative_path(path).is_err(), "{path}");
        }
        assert_eq!(relative_path(r"data\scene.bin").unwrap(), Path::new("data/scene.bin"));
        assert!(filename(r"data\game.inf").is_err());
    }

    #[test]
    fn wave_master_installer_rolls_back_if_publication_fails() {
        let temp = Stage::new(&std::env::temp_dir()).unwrap();
        let mut stage = Stage::new(&temp.root).unwrap();
        let existing = temp.root.join("existing.dat");
        let new = temp.root.join("new.dat");
        let missing = temp.root.join("missing.dat");
        fs::write(&existing, b"previous").unwrap();
        let mut updates = Vec::new();
        fs::write(
            stage_update(&stage, &mut updates, existing.clone()).unwrap(),
            b"replacement",
        )
        .unwrap();
        fs::write(
            stage_update(&stage, &mut updates, new.clone()).unwrap(),
            b"new",
        )
        .unwrap();
        stage_update(&stage, &mut updates, missing.clone()).unwrap();
        assert!(publish(&mut updates, &mut [&mut stage]).is_err());
        assert_eq!(fs::read(existing).unwrap(), b"previous");
        assert!(!new.exists());
        assert!(!missing.exists());
    }
}
