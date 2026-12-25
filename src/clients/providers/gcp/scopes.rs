//! OAuth scopes: what a token may be used for. IAM roles still decide what it can reach.

/// Every Google Cloud API. Does not include Workspace APIs such as Sheets and Drive.
pub const CLOUD_PLATFORM: &str = "https://www.googleapis.com/auth/cloud-platform";
/// Cloud Storage, with changes to object metadata and access.
pub const STORAGE: &str = "https://www.googleapis.com/auth/devstorage.full_control";
/// Cloud KMS.
pub const KMS: &str = "https://www.googleapis.com/auth/cloudkms";
/// Compute Engine, which includes Cloud CDN.
pub const COMPUTE: &str = "https://www.googleapis.com/auth/compute";
/// Read and change spreadsheets.
pub const SHEETS: &str = "https://www.googleapis.com/auth/spreadsheets";
/// Read spreadsheets.
pub const SHEETS_READONLY: &str = "https://www.googleapis.com/auth/spreadsheets.readonly";
/// Read and change all files in Drive.
pub const DRIVE: &str = "https://www.googleapis.com/auth/drive";
/// Read all files in Drive.
pub const DRIVE_READONLY: &str = "https://www.googleapis.com/auth/drive.readonly";
/// Read and change only the Drive files this app created or was given.
pub const DRIVE_FILE: &str = "https://www.googleapis.com/auth/drive.file";
