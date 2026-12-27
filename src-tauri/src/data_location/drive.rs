//! 仅为迁移选择并发策略。无法确认单一磁盘或寻道成本时，沿用常规策略。
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    Solid,
    HddToSolid,
    SeparateHdd,
    SharedHdd,
    Unknown,
}

impl Layout {
    pub(super) fn copy_workers(self) -> usize {
        let limit = if self == Self::Solid { 5 } else { 3 };
        std::thread::available_parallelism().map_or(3, |n| n.get().min(limit))
    }

    pub(super) fn solid_target(self) -> bool {
        matches!(self, Self::Solid | Self::HddToSolid)
    }

    // 重启后只读目标盘，不必继续受源盘寻道速度限制。
    pub(super) fn verifiers(self) -> usize {
        let limit = if self.solid_target() { 5 } else { 3 };
        std::thread::available_parallelism().map_or(3, |n| n.get().min(limit))
    }

    pub(super) fn confirmations(self) -> usize {
        let limit = match self {
            Self::Solid | Self::SeparateHdd | Self::HddToSolid => 12,
            Self::SharedHdd => 10,
            Self::Unknown => 8,
        };
        // 同步落盘以等待 I/O 为主。低核心数机器仍给前台留出调度余量。
        std::thread::available_parallelism().map_or(8, |n| n.get().saturating_mul(2).min(limit))
    }

    pub(super) fn removals(self) -> usize {
        let limit = match self {
            Self::Solid | Self::SeparateHdd => 3,
            Self::HddToSolid | Self::SharedHdd | Self::Unknown => 2,
        };
        std::thread::available_parallelism().map_or(2, |n| n.get().min(limit))
    }

    pub(super) fn large_writers(self) -> usize {
        match self {
            Self::SeparateHdd => 2,
            Self::Solid => 5,
            _ => 3,
        }
    }
}

// 只为当前档案任务探测一次。切换目录或重启后，卷与设备的对应关系可能已经改变。
pub(super) fn layout(source: &Path, target: &Path) -> Layout {
    #[cfg(windows)]
    if let (Some(src), Some(dst)) = (windows::letter(source), windows::letter(target)) {
        let Some(a) = windows::disk(src) else {
            return Layout::Unknown;
        };
        let b = if src == dst {
            Some(a)
        } else {
            windows::disk(dst)
        };
        if let Some(b) = b {
            return classify(a, b, windows::seek_penalty);
        }
    }
    #[cfg(not(windows))]
    let _ = (source, target);
    Layout::Unknown
}

#[cfg(any(windows, test))]
fn classify(src: u32, dst: u32, mut penalty: impl FnMut(u32) -> Option<bool>) -> Layout {
    // 不同盘符可能属于同一设备。对同一设备只取一次寻道信息。
    let source = penalty(src);
    if src == dst {
        return match source {
            Some(false) => Layout::Solid,
            Some(true) => Layout::SharedHdd,
            None => Layout::Unknown,
        };
    }
    match (source, penalty(dst)) {
        (Some(false), Some(false)) => Layout::Solid,
        (Some(false), Some(true)) => Layout::SeparateHdd,
        (Some(true), Some(false)) => Layout::HddToSolid,
        _ => Layout::Unknown,
    }
}

// 关键文件可以来自不同的源盘，分组落盘只取决于目标盘。
pub(super) fn seek_penalty(target: &Path) -> bool {
    #[cfg(windows)]
    {
        windows::letter(target)
            .and_then(windows::disk)
            .and_then(windows::seek_penalty)
            == Some(true)
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        false
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        fs::{File, OpenOptions},
        mem::{size_of, zeroed},
        os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        path::{Component, Path, Prefix},
        ptr::{addr_of, addr_of_mut, null, null_mut},
    };
    use windows_sys::Win32::{
        Storage::FileSystem::{
            FILE_SHARE_READ, FILE_SHARE_WRITE, IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
        },
        System::{
            Ioctl::{
                PropertyStandardQuery, StorageDeviceSeekPenaltyProperty,
                DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY,
                STORAGE_PROPERTY_QUERY, VOLUME_DISK_EXTENTS,
            },
            IO::DeviceIoControl,
        },
    };

    fn device(name: String) -> Option<File> {
        // 仅申请元数据查询，不申请读写权限，也不独占卷或磁盘。
        OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(name)
            .ok()
    }

    pub(super) fn letter(path: &Path) -> Option<u8> {
        let mut parts = path.components();
        let (Some(Component::Prefix(prefix)), Some(Component::RootDir)) =
            (parts.next(), parts.next())
        else {
            return None;
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            return None;
        };
        if parts.any(|part| !matches!(part, Component::Normal(_))) {
            return None;
        }
        Some(letter.to_ascii_uppercase())
    }

    pub(super) fn disk(letter: u8) -> Option<u32> {
        let volume = device(format!(r"\\.\{}:", char::from(letter)))?;
        let size = size_of::<VOLUME_DISK_EXTENTS>() as u32;
        let mut returned = 0;
        // SAFETY: 输出结构仅含整数，零值有效。单段缓冲区与卷句柄在同步调用期间有效。
        let mut extents: VOLUME_DISK_EXTENTS = unsafe { zeroed() };
        let ok = unsafe {
            DeviceIoControl(
                volume.as_raw_handle(),
                IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS,
                null(),
                0,
                addr_of_mut!(extents).cast(),
                size,
                &mut returned,
                null_mut(),
            )
        };
        (ok != 0
            && returned == size
            && extents.NumberOfDiskExtents == 1
            && extents.Extents[0].ExtentLength > 0)
            .then_some(extents.Extents[0].DiskNumber)
    }

    pub(super) fn seek_penalty(id: u32) -> Option<bool> {
        let drive = device(format!(r"\\.\PhysicalDrive{id}"))?;
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceSeekPenaltyProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let size = size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32;
        let mut returned = 0;
        // SAFETY: 结构仅含整数。同步查询使用各自类型的实际大小，不保留缓冲区指针。
        let mut info: DEVICE_SEEK_PENALTY_DESCRIPTOR = unsafe { zeroed() };
        let ok = unsafe {
            DeviceIoControl(
                drive.as_raw_handle(),
                IOCTL_STORAGE_QUERY_PROPERTY,
                addr_of!(query).cast(),
                size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                addr_of_mut!(info).cast(),
                size,
                &mut returned,
                null_mut(),
            )
        };
        (ok != 0 && returned == size && info.Size == size && info.Version == size)
            .then_some(info.IncursSeekPenalty != 0)
    }
}

#[cfg(all(test, windows))]
#[test]
#[ignore = "read-only Windows disk metadata, set AEGIS_BENCH_SOURCE and AEGIS_BENCH_TARGET"]
fn migration_disk_probe() {
    let (Some(src), Some(dst)) = (
        std::env::var_os("AEGIS_BENCH_SOURCE"),
        std::env::var_os("AEGIS_BENCH_TARGET"),
    ) else {
        return;
    };
    let (src, dst) = (Path::new(&src), Path::new(&dst));
    let a = windows::letter(src).and_then(windows::disk);
    let b = windows::letter(dst).and_then(windows::disk);
    eprintln!(
        "source_disk={a:?} target_disk={b:?} source_seek={:?} target_seek={:?} group_writes={} layout={:?}",
        a.and_then(windows::seek_penalty),
        b.and_then(windows::seek_penalty),
        seek_penalty(dst),
        layout(src, dst)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_separate_solid_to_rotating_disk_limits_large_batches() {
        use Layout::*;
        for layout in [Unknown, SharedHdd, SeparateHdd, Solid, HddToSolid] {
            assert_eq!(layout.large_writers() == 2, layout == SeparateHdd);
            assert!(layout.copy_workers() <= 5);
            assert!(layout.verifiers() <= 5);
            assert!(layout.confirmations() <= 12);
            assert!(layout.removals() <= 3);
        }
    }

    #[test]
    fn same_device_is_probed_once_even_for_different_partitions() {
        for (penalty, expected) in [
            (Some(false), Layout::Solid),
            (Some(true), Layout::SharedHdd),
            (None, Layout::Unknown),
        ] {
            let mut calls = 0;
            let actual = classify(7, 7, |_| {
                calls += 1;
                penalty
            });
            assert_eq!(actual, expected);
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn distinct_devices_require_both_seek_costs_and_respect_direction() {
        for (src, dst, expected) in [
            (Some(false), Some(false), Layout::Solid),
            (Some(false), Some(true), Layout::SeparateHdd),
            (Some(true), Some(false), Layout::HddToSolid),
            (Some(true), None, Layout::Unknown),
            (Some(true), Some(true), Layout::Unknown),
            (None, Some(false), Layout::Unknown),
            (Some(false), None, Layout::Unknown),
        ] {
            assert_eq!(
                classify(0, 1, |id| if id == 0 { src } else { dst }),
                expected
            );
        }
    }

    #[test]
    fn rotating_source_uses_ordered_copy_and_independent_solid_verification() {
        let layout = Layout::HddToSolid;
        assert!(layout.copy_workers() <= 3);
        assert!(layout.large_writers() >= layout.copy_workers());
        assert_eq!(layout.verifiers(), Layout::Solid.verifiers());
        assert_eq!(layout.confirmations(), Layout::Solid.confirmations());
        assert_eq!(layout.removals(), Layout::SharedHdd.removals());
        assert!(!Layout::Unknown.solid_target());
        assert!(!Layout::SharedHdd.solid_target());
        assert!(!Layout::SeparateHdd.solid_target());
    }

    #[cfg(windows)]
    #[test]
    fn only_absolute_drive_paths_participate_in_tuning() {
        assert_eq!(windows::letter(Path::new(r"c:\data")), Some(b'C'));
        for path in [
            r"data",
            r"C:data",
            r"C:\data\..\other",
            r"\\server\share\data",
            r"\\?\C:\data",
            r"\\.\PhysicalDrive0",
        ] {
            assert_eq!(windows::letter(Path::new(path)), None);
        }
    }
}
