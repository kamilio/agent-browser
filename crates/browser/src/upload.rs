use std::collections::BTreeMap;

/// Maximum chunk bytes per `upload-write` call (`32_768` bytes).
///
/// Mirrors `src/upload-protocol.ts` (`uploadProtocolLimits.maxChunkBytes`).
pub const MAX_UPLOAD_CHUNK_BYTES: usize = 32_768;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadFileSpec {
    pub name: String,
    pub mime_type: String,
    pub expected_bytes: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadTransferInfo {
    pub id: String,
    pub reference: String,
    pub files_count: usize,
    pub total_bytes: usize,
    pub received_bytes: usize,
    pub committed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadCommitResult {
    pub id: String,
    pub reference: String,
    pub files_count: usize,
    pub total_bytes: usize,
    pub committed: bool,
    pub staging_released: bool,
    pub payloads: Vec<(String, String, Vec<u8>)>,
}

#[derive(Clone, Debug)]
struct StagedTransfer {
    id: String,
    reference: String,
    specs: Vec<UploadFileSpec>,
    buffers: Vec<Vec<u8>>,
}

#[derive(Clone, Debug, Default)]
pub struct UploadTransferManager {
    next_id: u64,
    transfers: BTreeMap<String, StagedTransfer>,
}

impl UploadTransferManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin(
        &mut self,
        reference: &str,
        specs: Vec<UploadFileSpec>,
    ) -> Result<UploadTransferInfo, String> {
        if reference.trim().is_empty() {
            return Err("Upload reference must not be empty".to_owned());
        }
        if specs.is_empty() || specs.len() > 64 {
            return Err("Upload must contain between 1 and 64 files".to_owned());
        }
        self.next_id += 1;
        let id = format!("upload-{}", self.next_id);
        let total_bytes: usize = specs.iter().map(|s| s.expected_bytes).sum();
        let buffers = specs
            .iter()
            .map(|s| Vec::with_capacity(s.expected_bytes.min(65_536)))
            .collect();
        let info = UploadTransferInfo {
            id: id.clone(),
            reference: reference.to_owned(),
            files_count: specs.len(),
            total_bytes,
            received_bytes: 0,
            committed: false,
        };
        self.transfers.insert(
            id,
            StagedTransfer {
                id: info.id.clone(),
                reference: reference.to_owned(),
                specs,
                buffers,
            },
        );
        Ok(info)
    }

    pub fn write_chunk(
        &mut self,
        transfer_id: &str,
        file_index: usize,
        offset: usize,
        chunk_bytes: &[u8],
    ) -> Result<UploadTransferInfo, String> {
        if chunk_bytes.len() > MAX_UPLOAD_CHUNK_BYTES {
            return Err(format!(
                "Upload chunk ({}) exceeds 32 KiB limit",
                chunk_bytes.len()
            ));
        }
        let staged = self
            .transfers
            .get_mut(transfer_id)
            .ok_or_else(|| format!("Unknown upload transfer: {transfer_id}"))?;
        let spec = staged
            .specs
            .get(file_index)
            .ok_or_else(|| format!("Invalid upload file index: {file_index}"))?;
        let buf = &mut staged.buffers[file_index];
        if offset != buf.len() {
            return Err(format!(
                "Out-of-order upload chunk offset {offset} (expected {})",
                buf.len()
            ));
        }
        if buf.len() + chunk_bytes.len() > spec.expected_bytes {
            return Err("Upload chunk exceeds declared file byte length".to_owned());
        }
        buf.extend_from_slice(chunk_bytes);
        let received_bytes: usize = staged.buffers.iter().map(Vec::len).sum();
        let total_bytes: usize = staged.specs.iter().map(|s| s.expected_bytes).sum();
        Ok(UploadTransferInfo {
            id: staged.id.clone(),
            reference: staged.reference.clone(),
            files_count: staged.specs.len(),
            total_bytes,
            received_bytes,
            committed: false,
        })
    }

    pub fn commit(&mut self, transfer_id: &str) -> Result<UploadCommitResult, String> {
        let staged = self
            .transfers
            .remove(transfer_id)
            .ok_or_else(|| format!("Unknown upload transfer: {transfer_id}"))?;
        for (idx, spec) in staged.specs.iter().enumerate() {
            if staged.buffers[idx].len() != spec.expected_bytes {
                return Err(format!(
                    "Incomplete upload for file '{}' ({}/{} bytes)",
                    spec.name,
                    staged.buffers[idx].len(),
                    spec.expected_bytes
                ));
            }
        }
        let total_bytes: usize = staged.buffers.iter().map(Vec::len).sum();
        let files_count = staged.specs.len();
        let payloads = staged
            .specs
            .into_iter()
            .zip(staged.buffers)
            .map(|(spec, bytes)| (spec.name, spec.mime_type, bytes))
            .collect();
        Ok(UploadCommitResult {
            id: staged.id,
            reference: staged.reference,
            files_count,
            total_bytes,
            committed: true,
            staging_released: true,
            payloads,
        })
    }

    pub fn cancel(&mut self, transfer_id: &str) -> bool {
        self.transfers.remove(transfer_id).is_some()
    }
}
