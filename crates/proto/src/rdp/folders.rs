//! Several shared folders on Linux, also read-only ones. The library behind it knows one folder and no such limit.

use std::collections::BTreeMap;

use ironrdp_pdu::{PduResult, pdu_other_err};
use ironrdp_rdpdr::{backend::{RdpdrBackend, RdpdrBackendFactory, RdpdrBackendFactoryResult, RdpdrBackendProduct, RdpdrDrive}, pdu::{RdpdrPdu, efs::*, esc::{ScardCall, ScardIoCtlCode}}};
use ironrdp_rdpdr_native::backend::NixRdpdrBackend;
use ironrdp_svc::SvcMessage;

#[derive(Clone, Debug)]
pub(super) struct Folder { pub id: u32, pub name: String, pub path: String, pub read_only: bool }

/// The last folder is only shared while it is needed.
pub(super) struct Factory(pub Vec<Folder>, pub Option<Folder>);

impl RdpdrBackendFactory for Factory {
    fn build_rdpdr_backend(&self) -> RdpdrBackendFactoryResult<RdpdrBackendProduct> {
        let folders = self.0.iter().chain(&self.1).map(|f| (f.id, (NixRdpdrBackend::new(f.path.clone()), f.read_only))).collect();
        Ok(RdpdrBackendProduct::new(Box::new(Folders(folders)), self.0.iter().map(|f| RdpdrDrive::new(f.id, f.name.clone())).collect()).with_drive_hotplug(self.1.is_some()))
    }
}

#[derive(Debug)]
struct Folders(BTreeMap<u32, (NixRdpdrBackend, bool)>);

ironrdp_core::impl_as_any!(Folders);

fn device(r: &ServerDriveIoRequest) -> u32 {
    use ServerDriveIoRequest as R;
    match r {
        R::ServerCreateDriveRequest(r) => &r.device_io_request,
        R::ServerDriveQueryInformationRequest(r) => &r.device_io_request,
        R::DeviceCloseRequest(r) => &r.device_io_request,
        R::ServerDriveQueryDirectoryRequest(r) => &r.device_io_request,
        R::ServerDriveNotifyChangeDirectoryRequest(r) => &r.device_io_request,
        R::ServerDriveQueryVolumeInformationRequest(r) => &r.device_io_request,
        R::DeviceControlRequest(r) => &r.header,
        R::DeviceReadRequest(r) => &r.device_io_request,
        R::DeviceWriteRequest(r) => &r.device_io_request,
        R::DeviceFlushBuffersRequest(r) => &r.device_io_request,
        R::ServerDriveSetInformationRequest(r) => &r.device_io_request,
        R::ServerDriveLockControlRequest(r) => &r.device_io_request,
        R::ServerDriveQuerySecurityRequest(r) => &r.device_io_request,
        R::ServerDriveSetSecurityRequest(r) => &r.device_io_request,
    }.device_id
}

/// Everything that could change a file or folder.
fn writes() -> DesiredAccess {
    type A = DesiredAccess;
    A::FILE_WRITE_DATA_OR_FILE_ADD_FILE | A::FILE_APPEND_DATA_OR_FILE_ADD_SUBDIRECTORY | A::FILE_WRITE_EA | A::FILE_WRITE_ATTRIBUTES | A::DELETE | A::WRITE_DAC | A::WRITE_OWNER | A::GENERIC_ALL | A::GENERIC_WRITE
}

/// Lets a request for a read-only folder through, or answers it.
fn only_read(r: ServerDriveIoRequest) -> PduResult<Result<ServerDriveIoRequest, Vec<SvcMessage>>> {
    use ServerDriveIoRequest as R;
    let answer = |p| Ok(Err(vec![SvcMessage::from(p)]));
    match r {
        R::ServerCreateDriveRequest(mut c) => {
            // "As much as I may" is only reading here, and "open or create" only opening.
            if c.desired_access.contains(DesiredAccess::MAXIMUM_ALLOWED) {
                c.desired_access.remove(DesiredAccess::MAXIMUM_ALLOWED);
                c.desired_access.insert(DesiredAccess::GENERIC_READ);
            }
            if c.create_disposition == CreateDisposition::FILE_OPEN_IF { c.create_disposition = CreateDisposition::FILE_OPEN }
            if c.desired_access.intersects(writes()) || c.create_disposition != CreateDisposition::FILE_OPEN || c.create_options.contains(CreateOptions::FILE_DELETE_ON_CLOSE) {
                return answer(RdpdrPdu::DeviceCreateResponse(DeviceCreateResponse { device_io_reply: DeviceIoResponse::new(c.device_io_request, NtStatus::ACCESS_DENIED), file_id: 0, information: Information::empty() }));
            }
            Ok(Ok(R::ServerCreateDriveRequest(c)))
        }
        R::DeviceWriteRequest(w) => answer(RdpdrPdu::DeviceWriteResponse(DeviceWriteResponse { device_io_reply: DeviceIoResponse::new(w.device_io_request, NtStatus::ACCESS_DENIED), length: 0 })),
        R::ServerDriveSetInformationRequest(s) => answer(RdpdrPdu::ClientDriveSetInformationResponse(ClientDriveSetInformationResponse::new(&s, NtStatus::ACCESS_DENIED).map_err(|_| pdu_other_err!("answering a request"))?)),
        r => Ok(Ok(r)),
    }
}

impl RdpdrBackend for Folders {
    fn reset(&mut self) -> PduResult<()> { self.0.values_mut().try_for_each(|f| f.0.reset()) }
    fn add_drive(&mut self, id: u32) -> PduResult<()> { if self.0.contains_key(&id) { Ok(()) } else { Err(pdu_other_err!("a folder that is not known")) } }
    fn remove_drive(&mut self, id: u32) -> PduResult<Vec<SvcMessage>> { self.0.get_mut(&id).map_or(Ok(()), |f| f.0.reset())?; Ok(vec![]) }
    fn handle_server_device_announce_response(&mut self, _: ServerDeviceAnnounceResponse) -> PduResult<()> { Ok(()) }
    fn handle_scard_call(&mut self, _: DeviceControlRequest<ScardIoCtlCode>, _: ScardCall) -> PduResult<Vec<SvcMessage>> { Ok(vec![]) }
    fn handle_drive_io_request(&mut self, r: ServerDriveIoRequest) -> PduResult<Vec<SvcMessage>> {
        let Some((folder, read_only)) = self.0.get_mut(&device(&r)) else { return Err(pdu_other_err!("a folder that is not shared")) };
        let r = if *read_only { match only_read(r)? { Ok(r) => r, Err(answer) => return Ok(answer) } } else { r };
        folder.handle_drive_io_request(r)
    }
}
