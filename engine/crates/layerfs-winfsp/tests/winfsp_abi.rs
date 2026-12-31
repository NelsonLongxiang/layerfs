#![cfg(feature = "winfsp")]
//! Layout contract only: no device, mount or driver is opened by this test.
#![cfg(all(windows, target_pointer_width = "64"))]
use layerfs_winfsp::ffi::*;
use std::mem::{align_of, offset_of, size_of};

#[test]
fn public_header_sizes_and_alignment_match() {
    assert_eq!(size_of::<FSP_FSCTL_VOLUME_PARAMS>(), 504);
    assert_eq!(size_of::<FSP_FILE_SYSTEM_INTERFACE>(), 64 * 8);
    assert_eq!(size_of::<FSP_FILE_SYSTEM>(), 792);
    assert_eq!(align_of::<FSP_FSCTL_VOLUME_PARAMS>(), 8);
    assert_eq!(offset_of!(FSP_FILE_SYSTEM, UserContext), 8);
}

#[test]
fn callback_slots_include_cleanup_and_close_before_read() {
    assert_eq!(offset_of!(FSP_FILE_SYSTEM_INTERFACE, Read), 8 * 8);
    assert_eq!(offset_of!(FSP_FILE_SYSTEM_INTERFACE, Write), 9 * 8);
    assert_eq!(offset_of!(FSP_FILE_SYSTEM_INTERFACE, ReadDirectory), 18 * 8);
    assert_eq!(offset_of!(FSP_FSCTL_VOLUME_PARAMS, SectorSize), 2);
    assert_eq!(offset_of!(FSP_FSCTL_VOLUME_PARAMS, Prefix), 40);
    assert_eq!(offset_of!(FSP_FSCTL_VOLUME_PARAMS, FileSystemName), 424);
}

#[test]
fn emit_layout_for_independent_c_header_comparison() {
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.size={}",
        size_of::<FSP_FSCTL_VOLUME_PARAMS>()
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.align={}",
        align_of::<FSP_FSCTL_VOLUME_PARAMS>()
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.Version={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, Version)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.SectorSize={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, SectorSize)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.SectorsPerAllocationUnit={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, SectorsPerAllocationUnit)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.MaxComponentLength={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, MaxComponentLength)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.VolumeCreationTime={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, VolumeCreationTime)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.VolumeSerialNumber={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, VolumeSerialNumber)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.TransactTimeout={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, TransactTimeout)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.IrpTimeout={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, IrpTimeout)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.IrpCapacity={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, IrpCapacity)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.FileInfoTimeout={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, FileInfoTimeout)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.Prefix={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, Prefix)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.FileSystemName={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, FileSystemName)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.VolumeInfoTimeout={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, VolumeInfoTimeout)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.DirInfoTimeout={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, DirInfoTimeout)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.SecurityTimeout={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, SecurityTimeout)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.StreamInfoTimeout={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, StreamInfoTimeout)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.EaTimeout={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, EaTimeout)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.FsextControlCode={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, FsextControlCode)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.Reserved32={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, Reserved32)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_PARAMS.Reserved64={}",
        offset_of!(FSP_FSCTL_VOLUME_PARAMS, Reserved64)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.size={}",
        size_of::<FSP_FILE_SYSTEM>()
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.align={}",
        align_of::<FSP_FILE_SYSTEM>()
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.Version={}",
        offset_of!(FSP_FILE_SYSTEM, Version)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.UserContext={}",
        offset_of!(FSP_FILE_SYSTEM, UserContext)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.VolumeName={}",
        offset_of!(FSP_FILE_SYSTEM, VolumeName)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.VolumeHandle={}",
        offset_of!(FSP_FILE_SYSTEM, VolumeHandle)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.EnterOperation={}",
        offset_of!(FSP_FILE_SYSTEM, EnterOperation)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.LeaveOperation={}",
        offset_of!(FSP_FILE_SYSTEM, LeaveOperation)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.Operations={}",
        offset_of!(FSP_FILE_SYSTEM, Operations)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.Interface={}",
        offset_of!(FSP_FILE_SYSTEM, Interface)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.DispatcherThread={}",
        offset_of!(FSP_FILE_SYSTEM, DispatcherThread)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.DispatcherThreadCount={}",
        offset_of!(FSP_FILE_SYSTEM, DispatcherThreadCount)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.DispatcherResult={}",
        offset_of!(FSP_FILE_SYSTEM, DispatcherResult)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.MountPoint={}",
        offset_of!(FSP_FILE_SYSTEM, MountPoint)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.MountHandle={}",
        offset_of!(FSP_FILE_SYSTEM, MountHandle)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.DebugLog={}",
        offset_of!(FSP_FILE_SYSTEM, DebugLog)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.OpGuardStrategy={}",
        offset_of!(FSP_FILE_SYSTEM, OpGuardStrategy)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.OpGuardLock={}",
        offset_of!(FSP_FILE_SYSTEM, OpGuardLock)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.UmFileContextIsUserContext2={}",
        offset_of!(FSP_FILE_SYSTEM, UmFileContextIsUserContext2)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM.UmFileContextIsFullContext={}",
        offset_of!(FSP_FILE_SYSTEM, UmFileContextIsFullContext)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.size={}",
        size_of::<FSP_FILE_SYSTEM_INTERFACE>()
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.align={}",
        align_of::<FSP_FILE_SYSTEM_INTERFACE>()
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.GetVolumeInfo={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, GetVolumeInfo)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.SetVolumeLabel={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, SetVolumeLabel)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.GetSecurityByName={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, GetSecurityByName)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Create={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Create)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Open={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Open)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Overwrite={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Overwrite)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Cleanup={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Cleanup)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Close={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Close)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Read={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Read)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Write={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Write)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Flush={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Flush)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.GetFileInfo={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, GetFileInfo)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.SetBasicInfo={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, SetBasicInfo)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.SetFileSize={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, SetFileSize)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.CanDelete={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, CanDelete)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Rename={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Rename)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.GetSecurity={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, GetSecurity)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.SetSecurity={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, SetSecurity)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.ReadDirectory={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, ReadDirectory)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.ResolveReparsePoints={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, ResolveReparsePoints)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.GetReparsePoint={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, GetReparsePoint)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.SetReparsePoint={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, SetReparsePoint)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.DeleteReparsePoint={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, DeleteReparsePoint)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.GetStreamInfo={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, GetStreamInfo)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.GetDirInfoByName={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, GetDirInfoByName)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Control={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Control)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.SetDelete={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, SetDelete)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.CreateEx={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, CreateEx)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.OverwriteEx={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, OverwriteEx)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.GetEa={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, GetEa)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.SetEa={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, SetEa)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Obsolete0={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Obsolete0)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.DispatcherStopped={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, DispatcherStopped)
    );
    println!(
        "WFSP_ABI FSP_FILE_SYSTEM_INTERFACE.Reserved={}",
        offset_of!(FSP_FILE_SYSTEM_INTERFACE, Reserved)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_INFO.size={}",
        size_of::<FSP_FSCTL_VOLUME_INFO>()
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_INFO.align={}",
        align_of::<FSP_FSCTL_VOLUME_INFO>()
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_INFO.TotalSize={}",
        offset_of!(FSP_FSCTL_VOLUME_INFO, TotalSize)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_INFO.FreeSize={}",
        offset_of!(FSP_FSCTL_VOLUME_INFO, FreeSize)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_INFO.VolumeLabelLength={}",
        offset_of!(FSP_FSCTL_VOLUME_INFO, VolumeLabelLength)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_VOLUME_INFO.VolumeLabel={}",
        offset_of!(FSP_FSCTL_VOLUME_INFO, VolumeLabel)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.size={}",
        size_of::<FSP_FSCTL_FILE_INFO>()
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.align={}",
        align_of::<FSP_FSCTL_FILE_INFO>()
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.FileAttributes={}",
        offset_of!(FSP_FSCTL_FILE_INFO, FileAttributes)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.ReparseTag={}",
        offset_of!(FSP_FSCTL_FILE_INFO, ReparseTag)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.AllocationSize={}",
        offset_of!(FSP_FSCTL_FILE_INFO, AllocationSize)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.FileSize={}",
        offset_of!(FSP_FSCTL_FILE_INFO, FileSize)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.CreationTime={}",
        offset_of!(FSP_FSCTL_FILE_INFO, CreationTime)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.LastAccessTime={}",
        offset_of!(FSP_FSCTL_FILE_INFO, LastAccessTime)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.LastWriteTime={}",
        offset_of!(FSP_FSCTL_FILE_INFO, LastWriteTime)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.ChangeTime={}",
        offset_of!(FSP_FSCTL_FILE_INFO, ChangeTime)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.IndexNumber={}",
        offset_of!(FSP_FSCTL_FILE_INFO, IndexNumber)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.HardLinks={}",
        offset_of!(FSP_FSCTL_FILE_INFO, HardLinks)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_FILE_INFO.EaSize={}",
        offset_of!(FSP_FSCTL_FILE_INFO, EaSize)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_DIR_INFO.size={}",
        size_of::<FSP_FSCTL_DIR_INFO>()
    );
    println!(
        "WFSP_ABI FSP_FSCTL_DIR_INFO.align={}",
        align_of::<FSP_FSCTL_DIR_INFO>()
    );
    println!(
        "WFSP_ABI FSP_FSCTL_DIR_INFO.Size={}",
        offset_of!(FSP_FSCTL_DIR_INFO, Size)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_DIR_INFO.FileInfo={}",
        offset_of!(FSP_FSCTL_DIR_INFO, FileInfo)
    );
    println!(
        "WFSP_ABI FSP_FSCTL_DIR_INFO.FileNameBuf={}",
        offset_of!(FSP_FSCTL_DIR_INFO, FileNameBuf)
    );
    println!("WFSP_ABI BOOLEAN.size={}", size_of::<BOOLEAN>());
}
