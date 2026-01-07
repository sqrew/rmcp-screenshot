//! rmcp-screenshot: MCP server for cross-platform screenshots
//!
//! Cross-platform via xcap crate (Linux X11/Wayland, macOS, Windows)

use base64::{engine::general_purpose::STANDARD, Engine};
use image::ImageFormat;
use rmcp::{
    handler::server::{router::tool::ToolRouter, wrapper::Parameters, ServerHandler},
    model::*,
    ErrorData as McpError,
    ServiceExt,
};
use schemars::JsonSchema;
use serde::Deserialize;
use std::io::Cursor;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};
use xcap::{Monitor, Window};

// === Parameter Types ===

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CaptureMonitorParams {
    #[schemars(description = "Monitor index (0-based). Use list_monitors to see available monitors. Defaults to primary monitor if not specified.")]
    pub monitor_index: Option<usize>,
    #[schemars(description = "Image quality/size: 'full' (original), 'half' (50%), 'quarter' (25%). Defaults to 'quarter'.")]
    pub quality: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CaptureWindowParams {
    #[schemars(description = "Window title to capture (partial match, case-insensitive)")]
    pub title: String,
    #[schemars(description = "Image quality/size: 'full' (original), 'half' (50%), 'quarter' (25%). Defaults to 'quarter'.")]
    pub quality: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CaptureRegionParams {
    #[schemars(description = "X coordinate of top-left corner")]
    pub x: i32,
    #[schemars(description = "Y coordinate of top-left corner")]
    pub y: i32,
    #[schemars(description = "Width of region to capture")]
    pub width: u32,
    #[schemars(description = "Height of region to capture")]
    pub height: u32,
    #[schemars(description = "Monitor index (0-based). Defaults to primary monitor.")]
    pub monitor_index: Option<usize>,
}

// === Server ===

#[derive(Debug)]
pub struct ScreenshotServer {
    pub tool_router: ToolRouter<Self>,
}

impl Default for ScreenshotServer {
    fn default() -> Self {
        Self::new()
    }
}

impl ScreenshotServer {
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
        }
    }
}

/// Encode an image to base64 PNG, optionally scaling it down
fn encode_image(img: image::RgbaImage, quality: Option<&str>) -> Result<String, String> {
    use image::imageops::FilterType;

    let scale = match quality.unwrap_or("quarter") {
        "full" => 1.0,
        "half" => 0.5,
        "quarter" => 0.25,
        _ => 0.25,
    };

    let img = if scale < 1.0 {
        let new_width = (img.width() as f64 * scale) as u32;
        let new_height = (img.height() as f64 * scale) as u32;
        image::imageops::resize(&img, new_width, new_height, FilterType::Triangle)
    } else {
        img
    };

    let mut buf = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut buf, ImageFormat::Png)
        .map_err(|e| format!("Failed to encode image: {}", e))?;

    Ok(STANDARD.encode(buf.into_inner()))
}

#[rmcp::tool_router]
impl ScreenshotServer {
    #[rmcp::tool(description = "List all available monitors/displays")]
    pub async fn list_monitors(&self) -> Result<CallToolResult, McpError> {
        match Monitor::all() {
            Ok(monitors) => {
                let list: Vec<String> = monitors
                    .iter()
                    .enumerate()
                    .map(|(i, m)| {
                        format!(
                            "{}: {} ({}x{}){}",
                            i,
                            m.name(),
                            m.width(),
                            m.height(),
                            if m.is_primary() { " [primary]" } else { "" }
                        )
                    })
                    .collect();

                if list.is_empty() {
                    Ok(CallToolResult::success(vec![Content::text("No monitors found")]))
                } else {
                    Ok(CallToolResult::success(vec![Content::text(list.join("\n"))]))
                }
            }
            Err(e) => Ok(CallToolResult::success(vec![Content::text(
                format!("Failed to list monitors: {}", e)
            )])),
        }
    }

    #[rmcp::tool(description = "Capture a screenshot of a monitor. Returns base64 PNG image.")]
    pub async fn capture_monitor(
        &self,
        Parameters(params): Parameters<CaptureMonitorParams>,
    ) -> Result<CallToolResult, McpError> {
        let monitors = match Monitor::all() {
            Ok(m) => m,
            Err(e) => {
                return Ok(CallToolResult::success(vec![Content::text(
                    format!("Failed to get monitors: {}", e)
                )]));
            }
        };

        if monitors.is_empty() {
            return Ok(CallToolResult::success(vec![Content::text("No monitors found")]));
        }

        // Find the monitor to capture
        let monitor = if let Some(idx) = params.monitor_index {
            monitors.get(idx).ok_or_else(|| {
                format!("Monitor index {} out of range (0-{})", idx, monitors.len() - 1)
            })
        } else {
            // Default to primary or first
            monitors
                .iter()
                .find(|m| m.is_primary())
                .or(monitors.first())
                .ok_or_else(|| "No monitors available".to_string())
        };

        let monitor = match monitor {
            Ok(m) => m,
            Err(e) => {
                return Ok(CallToolResult::success(vec![Content::text(e)]));
            }
        };

        match monitor.capture_image() {
            Ok(img) => {
                match encode_image(img, params.quality.as_deref()) {
                    Ok(base64) => {
                        Ok(CallToolResult::success(vec![Content::image(base64, "image/png")]))
                    }
                    Err(e) => Ok(CallToolResult::success(vec![Content::text(e)])),
                }
            }
            Err(e) => Ok(CallToolResult::success(vec![Content::text(
                format!("Failed to capture monitor: {}", e)
            )])),
        }
    }

    #[rmcp::tool(description = "List all visible windows")]
    pub async fn list_windows(&self) -> Result<CallToolResult, McpError> {
        match Window::all() {
            Ok(windows) => {
                let list: Vec<String> = windows
                    .iter()
                    .enumerate()
                    .filter(|(_, w)| !w.is_minimized())
                    .map(|(i, w)| {
                        format!(
                            "{}: \"{}\" ({}x{} at {},{})",
                            i,
                            w.title(),
                            w.width(),
                            w.height(),
                            w.x(),
                            w.y()
                        )
                    })
                    .collect();

                if list.is_empty() {
                    Ok(CallToolResult::success(vec![Content::text("No visible windows found")]))
                } else {
                    Ok(CallToolResult::success(vec![Content::text(list.join("\n"))]))
                }
            }
            Err(e) => Ok(CallToolResult::success(vec![Content::text(
                format!("Failed to list windows: {}", e)
            )])),
        }
    }

    #[rmcp::tool(description = "Capture a screenshot of a specific window by title. Returns base64 PNG image.")]
    pub async fn capture_window(
        &self,
        Parameters(params): Parameters<CaptureWindowParams>,
    ) -> Result<CallToolResult, McpError> {
        let windows = match Window::all() {
            Ok(w) => w,
            Err(e) => {
                return Ok(CallToolResult::success(vec![Content::text(
                    format!("Failed to get windows: {}", e)
                )]));
            }
        };

        let search = params.title.to_lowercase();
        let window = windows
            .iter()
            .find(|w| w.title().to_lowercase().contains(&search));

        let window = match window {
            Some(w) => w,
            None => {
                return Ok(CallToolResult::success(vec![Content::text(
                    format!("No window found matching '{}'", params.title)
                )]));
            }
        };

        match window.capture_image() {
            Ok(img) => {
                match encode_image(img, params.quality.as_deref()) {
                    Ok(base64) => {
                        Ok(CallToolResult::success(vec![Content::image(base64, "image/png")]))
                    }
                    Err(e) => Ok(CallToolResult::success(vec![Content::text(e)])),
                }
            }
            Err(e) => Ok(CallToolResult::success(vec![Content::text(
                format!("Failed to capture window '{}': {}", window.title(), e)
            )])),
        }
    }

    #[rmcp::tool(description = "Capture a specific region of the screen. Returns base64 PNG image.")]
    pub async fn capture_region(
        &self,
        Parameters(params): Parameters<CaptureRegionParams>,
    ) -> Result<CallToolResult, McpError> {
        let monitors = match Monitor::all() {
            Ok(m) => m,
            Err(e) => {
                return Ok(CallToolResult::success(vec![Content::text(
                    format!("Failed to get monitors: {}", e)
                )]));
            }
        };

        if monitors.is_empty() {
            return Ok(CallToolResult::success(vec![Content::text("No monitors found")]));
        }

        let monitor = if let Some(idx) = params.monitor_index {
            monitors.get(idx)
        } else {
            monitors.iter().find(|m| m.is_primary()).or(monitors.first())
        };

        let monitor = match monitor {
            Some(m) => m,
            None => {
                return Ok(CallToolResult::success(vec![Content::text("No monitor found")]));
            }
        };

        // Capture full monitor first, then crop
        match monitor.capture_image() {
            Ok(full_img) => {
                // Crop to the requested region
                let x = params.x.max(0) as u32;
                let y = params.y.max(0) as u32;
                let width = params.width.min(full_img.width().saturating_sub(x));
                let height = params.height.min(full_img.height().saturating_sub(y));

                if width == 0 || height == 0 {
                    return Ok(CallToolResult::success(vec![Content::text(
                        "Region is out of bounds or has zero size"
                    )]));
                }

                let cropped = image::imageops::crop_imm(&full_img, x, y, width, height).to_image();

                // Don't scale region captures by default - they're already small
                match encode_image(cropped, Some("full")) {
                    Ok(base64) => {
                        Ok(CallToolResult::success(vec![Content::image(base64, "image/png")]))
                    }
                    Err(e) => Ok(CallToolResult::success(vec![Content::text(e)])),
                }
            }
            Err(e) => Ok(CallToolResult::success(vec![Content::text(
                format!("Failed to capture region: {}", e)
            )])),
        }
    }
}

#[rmcp::tool_handler]
impl ServerHandler for ScreenshotServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            protocol_version: ProtocolVersion::V_2024_11_05,
            capabilities: ServerCapabilities::builder().enable_tools().build(),
            server_info: Implementation::from_build_env(),
            instructions: Some(
                "Cross-platform screen capture. List and capture monitors, windows, or regions.".into(),
            ),
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .init();

    tracing::info!("Starting rmcp-screenshot server");

    let server = ScreenshotServer::new();
    let service = server.serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;

    tracing::info!("rmcp-screenshot server stopped");
    Ok(())
}
