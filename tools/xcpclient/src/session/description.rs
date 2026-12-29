//-----------------------------------------------------------------------------
// Module session::description
// The description of the target: the registry with events, calibration segments, measurement and calibration objects
//
// Session::load_a2l_with gets it from one of three sources:
//   - Upload of the A2L file from the XCP server
//   - Creation of an A2L file from the event and segment information of the XCP server and from an ELF file
//   - A local A2L file, checked against the EPK and the event and segment information of the XCP server, optionally corrected

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

#[allow(unused_imports)]
use log::{debug, error, info, trace, warn};
use xcp_registry::{McA2mlMode, McEvent, Registry};

use super::{A2lInfo, A2lSource, DefaultEvent, EpkCheck, Session};
use crate::a2l_fix;
use crate::elf_reader::{ElfFilter, ElfReader};
use crate::xcp_client::provide_aml;

//------------------------------------------------------------------------
// A2lOptions

/// Default of A2lOptions::max_struct_array, see the command line option --max-struct-array
pub const DEFAULT_MAX_STRUCT_ARRAY: usize = 16;

/// Where the A2L file comes from and how it is created, see the command line options of the same names
#[derive(Debug, Clone)]
pub struct A2lOptions {
    /// Name of the A2L file, overrides the name from the XCP server
    pub a2l: String,
    /// Directory for an A2L file which is uploaded or created under the name of the target (a2l not given), empty: the current directory
    /// In a directory given here, an existing file is replaced. In the current directory, an existing file with the name of the
    /// target is not overwritten by an upload, the upload goes to `<name>_upload.a2l`
    pub a2l_dir: String,
    /// Upload the A2L file from the XCP server
    pub upload_a2l: bool,
    /// Create an A2L file from XCP server information and the ELF file
    pub create_a2l: bool,
    /// Create an A2L file with events and calibration segments only
    pub create_a2l_template: bool,
    /// Correct the event ids and calibration segment numbers of the A2L file with XCP server information
    pub fix_a2l: bool,
    /// Embed the A2ML description into a created A2L file
    pub embed_aml: bool,
    /// Arrays of structs with more elements are not unrolled into basic type variables, 0 = no limit
    pub max_struct_array: usize,
    /// Name of the ELF file
    pub elf: String,
    /// Upload the ELF file from the XCP server
    pub upload_elf: bool,
    /// Parse only compilation units >= n
    pub elf_unit_limit_min: usize,
    /// Parse only compilation units <= n
    pub elf_unit_limit: usize,
    /// Regular expression to filter the variable names
    pub elf_var_filter: String,
    /// Regular expression to filter the compilation unit names
    pub elf_unit_filter: String,
    /// Skip variables without metadata
    pub elf_skip_no_metadata: bool,
    /// Event for variables without a fixed event
    pub default_event: Option<DefaultEvent>,
    /// Verbosity of the ELF reader: 0 prints nothing, 1 to 5 print the analysis of the ELF file to stdout
    pub verbose: usize,
}

impl Default for A2lOptions {
    fn default() -> Self {
        A2lOptions {
            a2l: String::new(),
            a2l_dir: String::new(),
            upload_a2l: false,
            create_a2l: false,
            create_a2l_template: false,
            fix_a2l: false,
            embed_aml: false,
            max_struct_array: DEFAULT_MAX_STRUCT_ARRAY,
            elf: String::new(),
            upload_elf: false,
            elf_unit_limit_min: 0,
            elf_unit_limit: usize::MAX,
            elf_var_filter: String::new(),
            elf_unit_filter: String::new(),
            elf_skip_no_metadata: false,
            default_event: None,
            verbose: 0,
        }
    }
}

//------------------------------------------------------------------------
// A2L file names

/// File name of the A2L file for a name: the name with the extension .a2l
/// The name of a target may contain dots ("hello_xcp_V2.3"), the extension is appended to it as text. Path::with_extension must
/// not be used for such names, it takes ".3" as the extension and replaces it
fn a2l_file_name(name: &str) -> String {
    if name.ends_with(".a2l") { name.to_string() } else { format!("{}.a2l", name) }
}

/// Path of the A2L file for a name given by the user: the name with the extension .a2l, if it has none
pub fn a2l_file_path(name: &str) -> PathBuf {
    PathBuf::from(a2l_file_name(name))
}

/// The path an A2L file is uploaded to, for the path built from the name of the target
/// An existing file is not overwritten, the upload goes to <name>_upload.a2l then: an XCPlite application writes its A2L file
/// <name>.a2l into its working directory and reads it for the upload. A client which runs in the same directory and uploads to
/// the same name would overwrite the file of the application while it is read
fn upload_a2l_path(a2l_path: &Path, exists: impl Fn(&Path) -> bool) -> PathBuf {
    if !exists(a2l_path) {
        return a2l_path.to_path_buf();
    }
    let file_name = a2l_path.file_name().unwrap_or_default().to_string_lossy();
    let name = file_name.strip_suffix(".a2l").unwrap_or(&file_name);
    a2l_path.with_file_name(format!("{}_upload.a2l", name))
}

//------------------------------------------------------------------------
// Session

// EPK mismatch in upload_a2l, load_a2l and create_a2l: an error
fn epk_mismatch_is_error(file_epk: &str, target_epk: &str) -> crate::Result<()> {
    Err(crate::Error::EpkMismatch {
        file: file_epk.to_string(),
        target: target_epk.to_string(),
    })
}

// A file the target does not have stays an error of its own kind, everything else is a text which says what failed
fn upload_failed(name: &str, e: Box<dyn std::error::Error>) -> crate::Error {
    match crate::Error::from(e) {
        crate::Error::NotAvailable(message) => crate::Error::NotAvailable(message),
        e => format!("{} upload failed: {}", name, e).into(),
    }
}

impl Session {
    /// Load the description of the target into the XCP client: upload the A2L file, create it or load it from a file
    /// Works connected and, for the creation from an ELF file and the load from a file, not connected
    /// confirm_epk_mismatch is called with the EPK of the file and the EPK of the target, when the EPK of a loaded A2L file or of
    /// the ELF file an A2L file is created from differs from the EPK of the target, an error aborts
    pub async fn load_a2l_with<F>(&mut self, options: &A2lOptions, confirm_epk_mismatch: F) -> crate::Result<()>
    where
        F: Fn(&str, &str) -> crate::Result<()>,
    {
        let (reg, source, mut default_event_id) = self.build_description(options, &confirm_epk_mismatch).await?;

        // Resolve the default event against the final event list, if not done yet, and use it for the measurement of variables without a fixed event
        if let Some(event) = &options.default_event
            && default_event_id.is_none()
        {
            default_event_id = Some(event.resolve(&reg)?);
        }
        if let (Some(DefaultEvent::Name(name)), Some(id)) = (&options.default_event, default_event_id) {
            info!("Default event '{}' resolved to event id {}", name, id);
        }
        self.xcp_client.set_default_event(default_event_id);

        // Assign the new registry to xcp_client
        let (events, segments) = (reg.event_list.len(), reg.cal_seg_list.len());
        self.xcp_client.set_registry(reg);
        self.a2l_info = Some(A2lInfo {
            a2l_path: self.a2l_path.clone(),
            source,
            epk_check: self.epk_check,
            events,
            segments,
            measurements: self.xcp_client.find_measurements(".*").len(),
            parameters: self.xcp_client.find_characteristics(".*").len(),
        });

        // Check the status of all calibration segments and goto working page
        if self.xcp_client.is_connected() {
            self.xcp_client.init_calibration_segments().await?;
        }

        Ok(())
    }

    /// Upload the A2L file from the target and load it
    /// The file is written to the working directory under the name of the target. A file of this name which is already there
    /// is kept, the upload goes to `<name>_upload.a2l` then
    pub async fn upload_a2l(&mut self) -> crate::Result<()> {
        if !self.xcp_client.is_connected() {
            return Err(crate::Error::NotConnected);
        }
        let options = A2lOptions {
            upload_a2l: true,
            ..Default::default()
        };
        self.load_a2l_with(&options, epk_mismatch_is_error).await
    }

    /// Load an A2L file
    /// Connected, the file is checked against the target: another EPK is an error, other event ids or calibration segment
    /// numbers are logged as warnings
    pub async fn load_a2l(&mut self, a2l_file: impl AsRef<Path>) -> crate::Result<()> {
        let options = A2lOptions {
            a2l: a2l_file.as_ref().to_string_lossy().into_owned(),
            ..Default::default()
        };
        self.load_a2l_with(&options, epk_mismatch_is_error).await
    }

    /// Create an A2L file from an ELF file and load it
    /// Connected, the events and calibration segments come from the target, the A2L file gets the name of the target, and an
    /// EPK of the ELF file which differs from the EPK of the target is an error. Not connected, it gets the name of the ELF file
    /// The A2L file is written to the working directory
    pub async fn create_a2l(&mut self, elf_file: impl AsRef<Path>) -> crate::Result<()> {
        let elf_file = elf_file.as_ref();
        // Without a target there is no name for the A2L file
        let a2l = if self.a2l_name.is_empty() && self.ecu_name.is_empty() {
            elf_file.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default()
        } else {
            String::new()
        };
        let options = A2lOptions {
            a2l,
            elf: elf_file.to_string_lossy().into_owned(),
            create_a2l: true,
            ..Default::default()
        };
        self.load_a2l_with(&options, epk_mismatch_is_error).await
    }

    /// Create an A2L file without using it as the description of this session: from an ELF file, with the event and segment
    /// information of the target if connected, offline if not
    /// options are those of load_a2l_with which create an A2L file (elf, create_a2l, create_a2l_template)
    /// Returns what was written. The description loaded into the session is not changed
    pub async fn create_a2l_file<F>(&mut self, options: &A2lOptions, confirm_epk_mismatch: F) -> crate::Result<A2lInfo>
    where
        F: Fn(&str, &str) -> crate::Result<()>,
    {
        if options.upload_a2l || !(options.create_a2l || options.create_a2l_template) {
            return Err("create_a2l_file: no A2L file to create".into());
        }
        // The state of the description in use is kept
        let saved = (self.a2l_path.clone(), self.segment_relative, self.epk_check, self.ecu_name.clone());
        let result = self.build_description(options, &confirm_epk_mismatch).await;
        let created = (self.a2l_path.clone(), self.epk_check);
        (self.a2l_path, self.segment_relative, self.epk_check, self.ecu_name) = saved;

        let (reg, source, _) = result?;
        let (measurements, parameters) = crate::xcp_client::XcpClient::count_objects(&reg);
        Ok(A2lInfo {
            a2l_path: created.0,
            source,
            epk_check: created.1,
            events: reg.event_list.len(),
            segments: reg.cal_seg_list.len(),
            measurements,
            parameters,
        })
    }

    // Build the registry with the description of the target: upload the A2L file, create it or load it from a file
    // Returns the registry, where it comes from and the default event id, if it was resolved for the creation
    // Sets a2l_path, segment_relative and epk_check
    async fn build_description<F>(&mut self, options: &A2lOptions, confirm_epk_mismatch: &F) -> crate::Result<(Registry, A2lSource, Option<u16>)>
    where
        F: Fn(&str, &str) -> crate::Result<()>,
    {
        // Default event id, resolved from the default event once the registry event list is complete
        let mut default_event_id: Option<u16> = None;
        self.epk_check = EpkCheck::NotChecked;
        let source;

        //----------------------------------------------------------------
        // Create a new empty A2L registry
        let mut reg = Registry::new();
        if !self.ecu_name.is_empty() {
            reg.application.set_info(self.ecu_name.clone(), "-", 0);
        }
        reg.set_flatten_typedefs_mode(false);
        reg.set_flatten_array_limit((options.max_struct_array > 0).then_some(options.max_struct_array));
        reg.set_prefix_names_mode(false);
        reg.set_a2ml_mode(if options.embed_aml { McA2mlMode::Embed } else { McA2mlMode::Include });

        // The A2L file is written (uploaded or created), not loaded
        let create_a2l = options.create_a2l || options.create_a2l_template || !options.elf.is_empty() || options.upload_elf;
        let write_a2l = options.upload_a2l || create_a2l;

        // Set A2L file path to the given A2L file name or to GET_ID IDT_ASAM_NAME or IDT_ASCII
        // a2l_name_from_target: the file name is the name of the target, not a name the user has chosen
        let (a2l_path, a2l_name_from_target) = if !options.a2l.is_empty() {
            log::info!("Using A2L file name from command line argument: {}", options.a2l);
            // Add .a2l extension
            (PathBuf::from(a2l_file_name(&options.a2l)), false)
        } else {
            let name = if !self.a2l_name.is_empty() {
                log::info!("Using A2L file name from XCP server GET_ID ASAM_NAME: {}", self.a2l_name);
                &self.a2l_name
            } else if !self.ecu_name.is_empty() {
                log::info!("Using A2L file name from XCP server GET_ID ASCII: {}", self.ecu_name);
                &self.ecu_name
            } else {
                return Err("^No A2L file name specified, use --a2l commandline parameter".into());
            };
            // A file which is written under the name of the target goes to the directory for such files, if there is one
            if write_a2l && !options.a2l_dir.is_empty() {
                (Path::new(&options.a2l_dir).join(a2l_file_name(name)), true)
            } else {
                (PathBuf::from(a2l_file_name(name)), true)
            }
        };
        self.a2l_path = a2l_path;
        info!("A2L path: {}", self.a2l_path.display());

        //----------------------------------------------------------------
        // Upload A2L
        // From XCP server and load it into the registry
        if options.upload_a2l {
            self.upload_a2l_into(&mut reg, a2l_name_from_target, options.a2l_dir.is_empty()).await?;
            source = A2lSource::Uploaded;
        }
        //
        //----------------------------------------------------------------
        // Create A2L file
        // If an ELF file is available, create an A2L file from the XCP server information and the ELF file
        // If option create_a2l is specified and no ELF file, create a A2L template from XCP server information
        else if create_a2l {
            default_event_id = self.create_a2l_into(&mut reg, options, confirm_epk_mismatch).await?;
            source = A2lSource::Created;
        }
        //----------------------------------------------------------------
        // Load A2L from local file
        // If not upload or create option load A2L from specified file into reg
        else {
            self.load_a2l_into(&mut reg, options, confirm_epk_mismatch).await?;
            source = A2lSource::Loaded;
        }

        Ok((reg, source, default_event_id))
    }

    //------------------------------------------------------------------------
    // Upload the A2L file from the XCP server and load it into the registry

    async fn upload_a2l_into(&mut self, reg: &mut Registry, a2l_name_from_target: bool, options_a2l_dir_is_empty: bool) -> crate::Result<()> {
        // Don't overwrite an existing A2L file with the name of the target, it may be the file of an XCP demo running in the same directory
        // A file name the user has given is used as it is, and in a directory of its own (a2l_dir) the last upload is replaced
        if a2l_name_from_target && options_a2l_dir_is_empty {
            let upload_path = upload_a2l_path(&self.a2l_path, |path| path.exists());
            if upload_path != self.a2l_path {
                warn!(
                    "The A2L file '{}' already exists and has the A2L file name of the XCP server, uploading to {}",
                    self.a2l_path.display(),
                    upload_path.display()
                );
                self.a2l_path = upload_path;
            }
        }

        // A file name the user has given is used as it is
        if !a2l_name_from_target && self.a2l_path.exists() {
            info!("A2L file {} already exists, overwriting", self.a2l_path.display());
        }

        // Upload A2L file
        let res = self.xcp_client.upload_a2l_into_registry(&self.a2l_path, reg).await;
        if let Err(e) = res {
            return Err(upload_failed("A2L", e));
        }
        Ok(())
    }

    //------------------------------------------------------------------------
    // Create an A2L file
    // Read segment and event information obtained from the XCP server into registry
    // Add measurement and calibration variables from ELF file if specified
    // Addressing scheme may be XCPLITE__ACSDD or XCPLITE__CASDD depending on the target configuration
    // Returns the default event id, if it was resolved for the registration of the variables

    async fn create_a2l_into<F>(&mut self, reg: &mut Registry, options: &A2lOptions, confirm_epk_mismatch: &F) -> crate::Result<Option<u16>>
    where
        F: Fn(&str, &str) -> crate::Result<()>,
    {
        let elf_filename = &options.elf;
        let upload_elf = options.upload_elf;
        let create_a2l_template = options.create_a2l_template;
        let verbose = options.verbose;
        let mut default_event_id: Option<u16> = None;

        let mode = if create_a2l_template {
            if !elf_filename.is_empty() || upload_elf {
                "target XCP event/segment and ELF/DWARF event/segment information (template, no variables), online mode"
            } else {
                "target XCP event/segment information only (template, no variables), online mode"
            }
        } else if self.xcp_client.is_connected() {
            if !elf_filename.is_empty() || upload_elf {
                "target XCP event/segment and ELF/DWARF variable and type information, online mode"
            } else {
                "target XCP event/segment information only, online mode"
            }
        } else {
            "ELF/DWARF information only,  offline mode"
        };
        info!("Generate A2L file {} with {} ", self.a2l_path.display(), mode);

        // Set registry XCP transport layer information for A2L file: IP address and port number
        let ipv4_addr = match self.dest_addr.ip() {
            std::net::IpAddr::V4(v4) => v4,
            std::net::IpAddr::V6(_) => Ipv4Addr::new(127, 0, 0, 1),
        };
        reg.set_xcp_eth_params(self.protocol.as_str(), ipv4_addr, self.dest_addr.port());

        // If there is an ECU online, get event and segment information via XCP
        if self.xcp_client.is_connected() {
            self.xcp_client.get_event_segment_info(reg).await?;
        }

        // Read ELF/DWARF information for events, segments and (unless a template is created) variables
        // Events and calibration segments found in the ELF file, must match the XCP server information if present
        // If not, they are created, but with dummy event id and segment number, which has to be fixed later !!!
        if !elf_filename.is_empty() || upload_elf {
            // Upload ELF file
            if upload_elf {
                if elf_filename.is_empty() {
                    return Err("ELF file name not specified".into());
                }
                info!("Upload ELF file: {}", elf_filename);
                let res = self.xcp_client.upload_elf_file(elf_filename).await;
                if let Err(e) = res {
                    return Err(upload_failed("ELF", e));
                }
            }

            // The compilation unit and variable name selection, built and validated once here and then carried by the ELF reader
            let elf_filter = ElfFilter::new(options.elf_unit_limit_min, options.elf_unit_limit, &options.elf_unit_filter, &options.elf_var_filter)?;

            // Read ELF file and DWARF debug information, compilation unit number may be limited to reduce processing time and memory needed
            info!("Reading ELF file: {}", elf_filename);
            let elf_reader = ElfReader::new(elf_filename, verbose, elf_filter).map_err(|e| format!("Failed to read ELF file '{}': {}", elf_filename, e))?;
            elf_reader.log_compilers();

            if verbose > 0 {
                elf_reader.debug_data.print_debug_info(verbose);
            }

            // Detect addressing scheme for calibration segments
            // Get target signature (CASDD, ACSDD, ...) from ELF file if available
            // true - addr_ext==0 is segment relative addressing, addr_ext==1 is absolute addressing
            // false - addr_ext==0 is absolute addressing, addr_ext==1 is segment relative addressing
            info!("===============================================================");
            self.segment_relative = {
                let signature = elf_reader.get_target_signature();
                if let Some(sig) = signature {
                    info!("Target signature found: {}", sig);
                    if sig.starts_with("C") { true } else { false }
                } else {
                    warn!("No target signature found in ELF file");
                    false
                }
            };
            let segment_relative = self.segment_relative;
            info!(
                "Using {} addressing for calibration segments",
                if segment_relative { "segment relative" } else { "absolute" }
            );

            // Register events from event creation markers (evt__name) in the code
            elf_reader.register_events(reg, verbose)?;

            // Register segments from segment creation markers (calseg__name) found in the code
            elf_reader.register_segments(reg, segment_relative, verbose)?;

            // Get the EPK string from debug_data and set it in the registry application version information, if available
            // After the segments, ADDR_EPK depends on the addressing mode and the epk segment
            elf_reader.register_epk_addr_info(reg, segment_relative, verbose);

            // Check the EPK of the ELF file against the EPK reported by the target
            // The EPK is the version string of the software, a mismatch means the ELF file is from another build than the
            // software on the target, and the addresses of the A2L file created from it may point at the wrong variables
            if !self.ecu_epk.is_empty() {
                let elf_epk = reg.application.get_version();
                if elf_epk.is_empty() {
                    warn!("ELF file {} has no EPK, cannot verify it matches the target", elf_filename);
                    self.epk_check = EpkCheck::NoEpkInA2l;
                } else if elf_epk != self.ecu_epk {
                    warn!(
                        "EPK mismatch: ELF file '{}' has EPK '{}', target reports EPK '{}'. Addresses may be wrong.",
                        elf_filename, elf_epk, self.ecu_epk
                    );
                    confirm_epk_mismatch(elf_epk, &self.ecu_epk)?;
                    self.epk_check = EpkCheck::MismatchAccepted;
                } else {
                    info!("EPK '{}' of ELF file and target match", self.ecu_epk);
                    self.epk_check = EpkCheck::Match;
                }
            }

            // Find event triggers in the code by their trigger markers (trg__mode__name) and register their location (compilation unit, function, CFA offset)
            elf_reader.register_event_locations(reg, verbose)?;

            // Register all accessible variables and their types
            // Skipped when a template is created; events and segments are still registered above
            if !create_a2l_template {
                // The event list is complete now (XCP server and ELF file), resolve the default event name to its id
                if let Some(event) = &options.default_event {
                    default_event_id = Some(event.resolve(reg)?);
                }
                elf_reader.register_variables(reg, segment_relative, verbose, default_event_id)?;
                // Register the captured local variables of the event triggers (DaqTriggerEventCapture)
                elf_reader.register_captures(reg, verbose)?;
                // Apply metadata (XCP_UNIT / XCP_LIMITS / XCP_COMMENT) from the xcp_meta ELF section
                elf_reader.register_metadata(reg, verbose)?;
                // Optionally remove all variables without any metadata (XCP_UNIT / XCP_LIMITS / XCP_COMMENT) from the registry
                if options.elf_skip_no_metadata {
                    let before = reg.instance_list.len();
                    reg.instance_list.retain(|inst| inst.get_mc_support_data().has_metadata());
                    let removed = before - reg.instance_list.len();
                    if verbose > 0 || removed > 0 {
                        info!("Removed {} variables without metadata ({} remaining)", removed, reg.instance_list.len());
                    }
                }
            }
        }

        // Write the registry to A2L file
        if !self.a2l_path.as_os_str().is_empty() {
            info!("===============================================================");
            if self.a2l_path.exists() {
                warn!("Overwriting existing A2L file: {}", self.a2l_path.display());
            }
            if self.ecu_name.is_empty() {
                self.ecu_name = "project_name".into();
            }
            let title_info = format!("Created by xcp_client with {} - {}", mode, chrono::Utc::now().format("%Y-%m-%d %H:%M:%S"));
            // The file includes XCP_104.aml, if the A2ML description is not embedded. Before the write: the registry checks the written file
            if !options.embed_aml {
                provide_aml(&self.a2l_path);
            }
            reg.write_a2l(
                &self.a2l_path,
                title_info.as_str(),
                &self.ecu_name,
                "",
                &self.ecu_name,
                if self.segment_relative { "XCPLITE__CASDD" } else { "XCPLITE__ACSDD" },
                true,
            )
            .map_err(|e| format!("Could not write A2L file '{}': {}", self.a2l_path.display(), e))?;
            info!("Created A2L with file: {} {}", self.a2l_path.display(), mode);
        }

        // The A2L file keeps the typedef structure, but xcp_client supports only basic type instances (see load_a2l_file_into_registry):
        // flatten the registry like loading an A2L file does, so listing, calibration and measurement work the same as with a loaded A2L file
        reg.flatten_typedefs();
        crate::xcp_client::XcpClient::warn_struct_arrays(reg);

        Ok(default_event_id)
    }

    //------------------------------------------------------------------------
    // Load the A2L file into the registry
    // Check the EPK and the event and calibration segment information against the XCP server
    // If fix_a2l is specified, correct the A2L file with the XCP server information, otherwise just warn about differences

    async fn load_a2l_into<F>(&mut self, reg: &mut Registry, options: &A2lOptions, confirm_epk_mismatch: &F) -> crate::Result<()>
    where
        F: Fn(&str, &str) -> crate::Result<()>,
    {
        info!("===============================================================");
        info!("Load A2L file: {}", self.a2l_path.display());
        self.xcp_client
            .load_a2l_file_into_registry(&self.a2l_path, reg)
            .map_err(|e| format!("Could not load A2L file '{}': {}", self.a2l_path.display(), e))?;

        // Check the A2L EPK against the EPK reported by the target.
        // The EPK is the firmware version string the A2L was generated from,
        // so a mismatch means this A2L describes different firmware and its
        // addresses may point at the wrong variables.
        if !self.ecu_epk.is_empty() {
            let a2l_epk = reg.application.get_version();
            if a2l_epk.is_empty() {
                warn!("A2L file {} has no EPK, cannot verify it matches the target", self.a2l_path.display());
                self.epk_check = EpkCheck::NoEpkInA2l;
            } else if a2l_epk != self.ecu_epk {
                warn!(
                    "EPK mismatch: A2L file '{}' has EPK '{}', target reports EPK '{}'. Addresses may be wrong.",
                    self.a2l_path.display(),
                    a2l_epk,
                    self.ecu_epk
                );
                confirm_epk_mismatch(a2l_epk, &self.ecu_epk)?;
                self.epk_check = EpkCheck::MismatchAccepted;
            } else {
                info!("EPK '{}' of A2L file and target match", self.ecu_epk);
                self.epk_check = EpkCheck::Match;
            }
        }

        let mut event_mapping: HashMap<u16, u16> = HashMap::new();
        let mut seg_mapping: HashMap<u16, u16> = HashMap::new();
        let mut missing_event_ids = 0;

        // Load the event and calibration segment information from target into a temporary registry and check if the given A2L file needs to be corrected
        let mut tmp_reg = Registry::new();
        self.xcp_client.get_event_segment_info(&mut tmp_reg).await?;

        // Check events
        if self.xcp_client.max_events() == 0 {
            warn!("XCP server does not support get event info, skipping event check");
        } else {
            for event in &tmp_reg.event_list {
                if let Some(e) = reg.event_list.find_event(event.get_name(), 0) {
                    if e.get_id() != event.get_id() {
                        warn!(
                            "Event id of '{}' differs, A2L file {} has id {}, target has id {}",
                            event.get_name(),
                            self.a2l_path.display(),
                            e.get_id(),
                            event.get_id()
                        );

                        // Create event mapping information in a hash map
                        event_mapping.insert(e.get_id(), event.get_id());
                    }
                } else {
                    warn!("Event '{}' missing in A2L file {}", event.get_name(), self.a2l_path.display());
                    missing_event_ids += 1;
                }
            }
        }

        // Check calibration segments
        if self.xcp_client.max_segments() == 0 {
            warn!("XCP server does not support get segment info, skipping calibration segment check");
        } else {
            for seg in &tmp_reg.cal_seg_list {
                if let Some(s) = reg.cal_seg_list.find_cal_seg(seg.get_name()) {
                    if s.get_index() != seg.get_index() {
                        warn!(
                            "Calibration segment index of '{}' differs, A2L file {} has index {}, target has index {}",
                            seg.get_name(),
                            self.a2l_path.display(),
                            s.get_index(),
                            seg.get_index()
                        );

                        // Create segment mapping information in a hash map
                        seg_mapping.insert(s.get_index(), seg.get_index());
                    }
                } else {
                    error!("Calibration segment '{}' missing in A2L file {}", seg.get_name(), self.a2l_path.display());
                }
            }
        }

        // Fix the registry used in this run and rewrite the A2L file
        // In the event list and calibration segment list, and in the addresses of all instances with XCPlite event relative
        // or calibration segment relative addressing, which contain the event id or segment number
        if options.fix_a2l {
            // Only an A2L file generated by xcpclient is corrected, the event ids and segment numbers of an A2L file generated offline
            // from the ELF file without section registration. Any other A2L file is rejected, it might lose information when rewritten
            let a2l_text = std::fs::read_to_string(&self.a2l_path).map_err(|e| format!("Could not read A2L file '{}': {}", self.a2l_path.display(), e))?;
            if !a2l_fix::is_created_by_xcpclient(&a2l_text) {
                return Err(format!(
                    "--fix-a2l: A2L file '{}' was not created by xcpclient, only A2L files created with --elf and --create-a2l can be corrected. \
                     Create the A2L file with --elf and --create-a2l while connected to the XCP server instead",
                    self.a2l_path.display()
                )
                .into());
            }
            if !event_mapping.is_empty() {
                info!("Event mapping information:");
                for (k, v) in &event_mapping {
                    info!("  {} -> {}", k, v);
                }
            }
            if !seg_mapping.is_empty() {
                info!("Calibration segment mapping information:");
                for (k, v) in &seg_mapping {
                    info!("  {} -> {}", k, v);
                }
            }
            let project_no = a2l_fix::get_project_no(&a2l_text);
            a2l_fix::apply_mappings(reg, &event_mapping, &seg_mapping, project_no.as_deref());

            if missing_event_ids > 0 {
                if missing_event_ids == 1 {
                    // Add a dummy event
                    match reg.event_list.add_event(McEvent::new("async", 0, 0, 0)) {
                        Ok(_) => {
                            warn!("XCPlite async event added");
                        }
                        Err(e) => warn!("Failed to add event 'async', Error: {}", e),
                    }
                } else {
                    warn!("A2L file {} is missing {} event ids, please correct manually", self.a2l_path.display(), missing_event_ids);
                }
            }

            if event_mapping.is_empty() && seg_mapping.is_empty() {
                info!("Event ids and calibration segment numbers of A2L file {} match the target", self.a2l_path.display());
            } else {
                let tl_params = match self.dest_addr.ip() {
                    std::net::IpAddr::V4(addr) => Some((self.protocol.as_str(), addr, self.dest_addr.port())),
                    _ => None,
                };
                a2l_fix::rewrite_a2l_file(&self.a2l_path, &event_mapping, &seg_mapping, tl_params, options.embed_aml)
                    .map_err(|e| format!("Could not rewrite A2L file '{}': {}", self.a2l_path.display(), e))?;
            }
        } else if !event_mapping.is_empty() || !seg_mapping.is_empty() {
            warn!("A2L file {} differs from target, use automatic correction (--fix-a2l)", self.a2l_path.display());
            info!("events: {:?}", event_mapping);
            info!("segments: {:?}", seg_mapping);
        }

        Ok(())
    }
}

//------------------------------------------------------------------------
// Tests

#[cfg(test)]
mod tests {
    use super::*;

    // The name of a target may contain dots, the EPK is part of the A2L name of XCPlite ("hello_xcp_V2.3")
    #[test]
    fn test_a2l_file_name() {
        assert_eq!(a2l_file_name("hello_xcp"), "hello_xcp.a2l");
        assert_eq!(a2l_file_name("hello_xcp_V2.3"), "hello_xcp_V2.3.a2l");
        assert_eq!(a2l_file_name("hello_xcp_V2.3.a2l"), "hello_xcp_V2.3.a2l");
        assert_eq!(a2l_file_name("dir.d/my.ecu.v1"), "dir.d/my.ecu.v1.a2l");
    }

    // An existing A2L file with the name of the target is not the upload destination
    #[test]
    fn test_upload_a2l_path() {
        let exists = |_: &Path| true;
        let missing = |_: &Path| false;
        assert_eq!(upload_a2l_path(Path::new("hello_xcp_V2.3.a2l"), missing), Path::new("hello_xcp_V2.3.a2l"));
        assert_eq!(upload_a2l_path(Path::new("hello_xcp_V2.3.a2l"), exists), Path::new("hello_xcp_V2.3_upload.a2l"));
        assert_eq!(upload_a2l_path(Path::new("hello_xcp.a2l"), exists), Path::new("hello_xcp_upload.a2l"));
        assert_eq!(upload_a2l_path(Path::new("dir.d/hello_xcp_V2.3.a2l"), exists), Path::new("dir.d/hello_xcp_V2.3_upload.a2l"));
    }

    // Regression test: the A2L file of an XCPlite application named <name>_V<epk>.a2l in the working directory was emptied
    // by an upload from this application, because the name with a dot was not recognized as the name of the existing file
    #[test]
    fn test_upload_a2l_path_existing_file_with_dot_in_name() {
        let dir = std::env::temp_dir().join(format!("xcpclient-test-upload-a2l-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a2l_path = dir.join(a2l_file_name("hello_xcp_V2.3"));
        std::fs::write(&a2l_path, "ASAP2_VERSION 1 71").unwrap();

        let upload_path = upload_a2l_path(&a2l_path, |path| path.exists());
        assert_ne!(upload_path, a2l_path);
        assert_eq!(upload_path, dir.join("hello_xcp_V2.3_upload.a2l"));
        // The upload is written to the other file, the existing file keeps its content
        std::fs::write(&upload_path, "uploaded").unwrap();
        assert_eq!(std::fs::read_to_string(&a2l_path).unwrap(), "ASAP2_VERSION 1 71");

        let _ = std::fs::remove_dir_all(&dir);
    }

    // load_a2l works without a connection, a file which does not exist is an error
    #[tokio::test]
    async fn test_load_a2l() {
        let dir = std::env::temp_dir().join(format!("xcpclient-test-load-a2l-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a2l_path = dir.join("test.a2l");
        let mut reg = Registry::new();
        reg.application.set_info("test", "-", 0);
        reg.event_list.add_event(McEvent::new("mainloop", 0, 0, 0)).unwrap();
        reg.write_a2l(&a2l_path, "test", "test", "", "test", "XCPLITE__ACSDD", false).unwrap();

        let mut session = Session::new(crate::xcp_client::TransportProtocol::Udp, "127.0.0.1:5555".parse().unwrap());
        assert!(session.a2l_info().is_none());
        assert!(session.registry().is_none());
        session.load_a2l(&a2l_path).await.unwrap();
        let info = session.a2l_info().unwrap();
        assert_eq!((info.source, info.events, info.epk_check), (A2lSource::Loaded, 1, EpkCheck::NotChecked));
        assert_eq!(session.a2l_path(), a2l_path);
        // The content of the A2L file is in the registry of the session
        assert_eq!(session.registry().unwrap().event_list.into_iter().map(|e| e.get_name()).collect::<Vec<_>>(), ["mainloop"]);

        assert!(session.load_a2l(dir.join("missing.a2l")).await.is_err());
        // An upload needs a connection
        assert!(matches!(session.upload_a2l().await, Err(crate::Error::NotConnected)));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
