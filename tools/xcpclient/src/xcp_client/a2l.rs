//--------------------------------------------------------------------------------------------------------------------------------------------------
// a2l.rs — ELF/A2L file upload and registry population

#![allow(dead_code)]

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};

use std::error::Error;
use std::io::Write;

use xcp_registry::McEvent;

use super::*;

/// Path of the temporary file an upload is written to: the file name with .part appended
fn partial_upload_path(path: &std::path::Path) -> std::path::PathBuf {
    let mut file_name = path.file_name().unwrap_or_default().to_os_string();
    file_name.push(".part");
    path.with_file_name(file_name)
}

/// The A2ML description of XCP, A2L files of XCPlite include it by name
const XCP_104_AML: &str = include_str!("../../XCP_104.aml");
const XCP_104_AML_NAME: &str = "XCP_104.aml";

/// Write XCP_104.aml into the directory of an A2L file, if it is not there
/// An A2L file of XCPlite includes it by name and the A2L reader looks for it next to the A2L file. An existing file is never replaced
/// Returns the path of the file if it was written
pub fn provide_aml(a2l_path: &std::path::Path) -> Option<std::path::PathBuf> {
    let directory = a2l_path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let aml_path = directory.join(XCP_104_AML_NAME);
    if aml_path.exists() {
        return None;
    }
    match std::fs::write(&aml_path, XCP_104_AML) {
        Ok(()) => {
            info!("{} written, it is included by A2L files of XCPlite", aml_path.display());
            Some(aml_path)
        }
        Err(e) => {
            warn!("Could not write {}: {}", aml_path.display(), e);
            None
        }
    }
}

impl XcpClient {
    //-------------------------------------------------------------------------------------------------
    // Upload of a file

    // Upload file_size bytes from the MTA of the XCP server into a file
    // The data is written to a temporary file, which gets its name when the upload is complete. A file with the name of the
    // uploaded file is not touched before: it may be the file the XCP server is reading for this upload (an XCPlite application
    // in the same directory), and a failed upload does not leave an empty or truncated file
    async fn upload_to_file(&mut self, path: &std::path::Path, file_size: u32) -> Result<(), Box<dyn Error>> {
        let partial_path = partial_upload_path(path);
        let result: Result<(), Box<dyn Error>> = async {
            let file = std::fs::File::create(&partial_path)?;
            let mut writer = std::io::BufWriter::new(file);
            let mut size = file_size;
            while size > 0 {
                let n = if size >= self.max_cto_size as u32 { self.max_cto_size - 1 } else { size as u8 };
                size -= n as u32;
                let data = self.upload(n).await?;
                trace!("xcp_client.upload: {} bytes = {:?}", data.len(), data);
                writer.write_all(&data[1..=n as usize])?;
            }
            writer.flush()?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                std::fs::rename(&partial_path, path)?;
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::remove_file(&partial_path);
                Err(e)
            }
        }
    }

    // The size of a file of the target, with GET_ID, which sets the MTA for its upload
    // Error::NotAvailable: the target has none. It answers size 0, or it does not know the id type or the command
    async fn get_file_size(&mut self, id_type: u8, name: &str) -> Result<u32, Box<dyn Error>> {
        let missing = |why: String| Box::new(crate::Error::NotAvailable(format!("{} file not available on the target, GET_ID {} {}", name, id_type, why)));
        match self.get_id(id_type).await {
            Ok((0, _)) => Err(missing("returned size 0".to_string())),
            Ok((size, _)) => Ok(size),
            Err(e) => match e.downcast_ref::<XcpError>().map(|e| e.get_error_code()) {
                Some(xcp::CRC_OUT_OF_RANGE | xcp::CRC_CMD_UNKNOWN | xcp::CRC_SUBCMD_UNKNOWN) => Err(missing(format!("failed: {}", e))),
                _ => Err(e),
            },
        }
    }

    //-------------------------------------------------------------------------------------------------
    // ELF upload

    /// Upload the ELF file of the target (GET_ID with the id type of XCPlite for the ELF file) and write it to a file
    pub async fn upload_elf_file<P: AsRef<std::path::Path>>(&mut self, elf_path: &P) -> Result<(), Box<dyn Error>> {
        // Send XCP GET_ID IDT_VECTOR_ELF_UPLOAD command to set MTA
        let file_size = self.get_file_size(IDT_VECTOR_ELF_UPLOAD, "ELF").await?;

        // Check if the ELF file already exists and warn about overwriting
        if elf_path.as_ref().exists() {
            info!("ELF file {} already exists, replacing it", elf_path.as_ref().display());
        }

        // Upload the ELF file
        info!("Upload ELF to {}", elf_path.as_ref().display());
        self.upload_to_file(elf_path.as_ref(), file_size).await?;
        debug!("ELF upload completed, {} bytes loaded", file_size);

        Ok(())
    }

    //-------------------------------------------------------------------------------------------------
    // A2L upload

    /// Upload the A2L file of the target (GET_ID 4) and write it to a file
    pub async fn upload_a2l_file<P: AsRef<std::path::Path>>(&mut self, a2l_path: &P) -> Result<(), Box<dyn Error>> {
        // Send XCP GET_ID 4 command to set MTA
        let file_size = self.get_file_size(IDT_ASAM_UPLOAD, "A2L").await?;

        // Check if the A2L file already exists and warn about overwriting
        if a2l_path.as_ref().exists() {
            info!("A2L file {} already exists, replacing it", a2l_path.as_ref().display());
        }

        // Upload the A2L file
        info!("Upload A2L to {}", a2l_path.as_ref().display());
        self.upload_to_file(a2l_path.as_ref(), file_size).await?;
        debug!("A2L upload completed, {} bytes loaded", file_size);

        Ok(())
    }

    /// Upload the A2L file of the target, write it to a file and load it into a registry
    pub async fn upload_a2l_into_registry<P: AsRef<std::path::Path>>(&mut self, a2l_path: &P, reg: &mut xcp_registry::Registry) -> Result<(), Box<dyn Error>> {
        // Upload the A2L file
        self.upload_a2l_file(&a2l_path).await?;
        provide_aml(a2l_path.as_ref());

        // Load the A2L file into the registry
        // @@@@ TODO xcp_client does not support arrays, instances and typedefs yet, flatten the registry and mangle the names
        // Arrays of structs larger than the flatten array limit of the registry stay instances of their typedef
        reg.load_a2l(&a2l_path, true, true, true, true)?;
        Self::warn_struct_arrays(reg);
        info!(
            " A2L file contains {} instances, {} events and {} calibration segments",
            reg.instance_list.len(),
            reg.event_list.len(),
            reg.cal_seg_list.len()
        );
        Ok(())
    }

    /// Load an A2L file into a registry
    pub fn load_a2l_file_into_registry<P: AsRef<std::path::Path>>(&mut self, a2l_path: &P, reg: &mut xcp_registry::Registry) -> Result<(), Box<dyn Error>> {
        // Not for a file which does not exist, the load fails then
        if a2l_path.as_ref().exists() {
            provide_aml(a2l_path.as_ref());
        }

        // Load the A2L file into the registry
        // @@@@ TODO xcp_client does not support arrays, instances and typedefs yet, flatten the registry and mangle the names
        // Arrays of structs larger than the flatten array limit of the registry stay instances of their typedef
        reg.load_a2l(&a2l_path, true, true, true, true)?;
        Self::warn_struct_arrays(reg);
        info!(
            " A2L file contains {} instances, {} events and {} calibration segments",
            reg.instance_list.len(),
            reg.event_list.len(),
            reg.cal_seg_list.len()
        );
        Ok(())
    }

    /// EPK from the registry, None if no registry is set
    pub fn get_epk(&self) -> Option<&str> {
        self.registry.as_ref().map(|r| r.application.get_version())
    }

    //------------------------------------------------------------------------
    // Get event and segment information from XCP server and add to registry

    /// Read the events and calibration segments from the XCP server and add them to a registry
    pub async fn get_event_segment_info(&mut self, reg: &mut xcp_registry::Registry) -> Result<(), Box<dyn Error>> {
        info!("Reading event and segment information from connected XCP server:");

        // Get event information
        for i in 0..self.max_events {
            let name = self.get_daq_event_info(i).await?;
            info!(" Event {}: {}", i, name);
            reg.event_list
                .add_event(McEvent::new(name, 0, i, 0))
                .map_err(|e| format!("Event {} of the XCP server can not be registered: {}", i, e))?;
        }

        // Get segment information
        for i in 0..self.max_segments {
            let (addr_ext, addr, length, name) = self.get_segment_info(i).await?;
            info!(" Segment {}: {} addr={}:0x{:08X} length={} ", i, name, addr_ext, addr, length);

            // Segment relative addressing is ignored, all addresses are treated as raw A2L addr_ext/addr
            reg.cal_seg_list
                .add_cal_seg_by_addr(name, Some(i), addr_ext, addr, length as u32)
                .map_err(|e| format!("Calibration segment {} of the XCP server can not be registered: {}", i, e))?;
        }

        Ok(())
    }

    //------------------------------------------------------------------------
    // Registry
    // Get a list of available measurement and calibration object names from registry matching a regular expression

    /// The registry set with set_registry, None if none is set
    pub fn get_registry(&self) -> Option<&xcp_registry::Registry> {
        self.registry.as_ref()
    }

    /// Number of measurable objects and of calibration objects in a registry
    /// Arrays of structs which are not unrolled (see is_struct_array) are not counted, they can not be measured or calibrated
    pub fn count_objects(reg: &xcp_registry::Registry) -> (usize, usize) {
        let measurements = reg.instance_list.into_iter().filter(|i| daq::is_measurable(i)).count();
        let parameters = reg.instance_list.into_iter().filter(|i| is_characteristic(i)).count();
        (measurements, parameters)
    }

    /// Warn about the arrays of structs of a flattened registry, which are not unrolled into basic type instances
    /// because they have more elements than the flatten array limit of the registry (--max-struct-array)
    pub fn warn_struct_arrays(reg: &xcp_registry::Registry) {
        for instance in reg.instance_list.into_iter().filter(|i| is_struct_array(i)) {
            warn!(
                "{} is an array [{}x{}] of struct {}, larger than {} elements, it is not unrolled and can not be measured or calibrated (--max-struct-array)",
                instance.get_name(),
                instance.x_dim(),
                instance.y_dim(),
                instance.get_typedef_name().unwrap_or_default(),
                reg.get_flatten_array_limit().unwrap_or_default()
            );
        }
    }

    /// The registry, an error if no description of the target is loaded
    pub(super) fn registry(&self) -> Result<&xcp_registry::Registry, Box<dyn Error>> {
        self.registry.as_ref().ok_or_else(|| "No A2L description of the target loaded".into())
    }

    /// Names of the calibration objects matching a regular expression, none if no description of the target is loaded
    /// Arrays of structs which are not unrolled (see is_struct_array) are left out, an invalid regular expression matches nothing
    pub fn find_characteristics(&self, expr: &str) -> Vec<String> {
        let Some(registry) = self.registry.as_ref() else {
            return Vec::new();
        };
        let Ok(regex) = regex::Regex::new(expr) else {
            return Vec::new();
        };
        registry
            .instance_list
            .into_iter()
            .filter(|i| is_characteristic(i) && regex.is_match(i.name.as_str()))
            .map(|i| i.name.to_string())
            .collect()
    }

    /// Names of the measurable instances matching a regular expression: MEASUREMENTs and CHARACTERISTICs with an event, see daq::is_measurable
    /// Arrays are included, an invalid regular expression matches nothing
    pub fn find_measurements(&self, expr: &str) -> Vec<String> {
        let Some(registry) = self.registry.as_ref() else {
            return Vec::new();
        };
        let Ok(regex) = regex::Regex::new(expr) else {
            return Vec::new();
        };
        registry
            .instance_list
            .into_iter()
            .filter(|i| daq::is_measurable(i) && regex.is_match(i.name.as_str()))
            .map(|i| i.name.to_string())
            .collect()
    }
}

//--------------------------------------------------------------------------------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    // The temporary file of an upload is next to the file, the name of the file is kept with its dots
    #[test]
    fn test_partial_upload_path() {
        assert_eq!(partial_upload_path(Path::new("hello_xcp_V2.3.a2l")), Path::new("hello_xcp_V2.3.a2l.part"));
        assert_eq!(partial_upload_path(Path::new("dir.d/app.elf")), Path::new("dir.d/app.elf.part"));
    }

    // An upload which fails does not touch an existing file with the name of the uploaded file and leaves no temporary file
    #[tokio::test]
    async fn test_failed_upload_keeps_existing_file() {
        let dir = std::env::temp_dir().join(format!("xcpclient-test-upload-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("hello_xcp_V2.3.a2l");
        std::fs::write(&path, "content").unwrap();

        // Not connected, the first UPLOAD command fails
        let addr: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);
        client.max_cto_size = 248;
        assert!(client.upload_to_file(&path, 1000).await.is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "content");
        assert!(!partial_upload_path(&path).exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    // XCP_104.aml is written next to an A2L file once, an existing file is kept as it is
    #[test]
    fn test_provide_aml() {
        let dir = std::env::temp_dir().join(format!("xcpclient-test-provide-aml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a2l_path = dir.join("hello_xcp_V2.3.a2l");
        let aml_path = dir.join(XCP_104_AML_NAME);

        assert_eq!(provide_aml(&a2l_path), Some(aml_path.clone()));
        assert_eq!(std::fs::read_to_string(&aml_path).unwrap(), XCP_104_AML);
        assert_eq!(provide_aml(&a2l_path), None);

        std::fs::write(&aml_path, "other content").unwrap();
        assert_eq!(provide_aml(&a2l_path), None);
        assert_eq!(std::fs::read_to_string(&aml_path).unwrap(), "other content");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // Loading an A2L file which includes XCP_104.aml puts the file next to it, nothing is written for a file which does not exist
    #[test]
    fn test_load_a2l_file_provides_aml() {
        let dir = std::env::temp_dir().join(format!("xcpclient-test-load-aml-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a2l_path = dir.join("test.a2l");
        let aml_path = dir.join(XCP_104_AML_NAME);
        let addr: SocketAddr = "127.0.0.1:5555".parse().unwrap();
        let mut client = XcpClient::new(TransportProtocol::Udp, addr, addr);

        let mut reg = xcp_registry::Registry::new();
        assert!(client.load_a2l_file_into_registry(&a2l_path, &mut reg).is_err());
        assert!(!aml_path.exists());

        // The registry writes the include by default
        let mut written = xcp_registry::Registry::new();
        written.application.set_info("test", "-", 0);
        written.write_a2l(&a2l_path, "test", "test", "", "test", "XCPLITE__ACSDD", false).unwrap();
        assert!(std::fs::read_to_string(&a2l_path).unwrap().contains("/include \"XCP_104.aml\""));
        assert!(!aml_path.exists());

        let mut reg = xcp_registry::Registry::new();
        client.load_a2l_file_into_registry(&a2l_path, &mut reg).unwrap();
        assert!(aml_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
