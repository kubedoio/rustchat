//! Centralized authorization and safe download-header helpers for uploaded files.

use uuid::Uuid;

use super::AppState;
use crate::error::{ApiResult, AppError};
use crate::models::FileInfo;
use crate::repositories::ChannelRepository;
use crate::services::audit::{audit, AuditAction};

/// Authorize access to an uploaded file.
///
/// - Channel-scoped files require current membership in that channel.
/// - Channel-less files are legacy/owner-scoped (for example files created
///   before channel enforcement): only the uploader or a global administrator
///   may access them. They are never publicly readable.
///
/// Profile images are served through the dedicated `/users/{id}/image`
/// endpoint and do not use this helper.
pub(crate) async fn check_file_access(
    state: &AppState,
    file: &FileInfo,
    viewer_id: Uuid,
    viewer_is_global_admin: bool,
) -> ApiResult<()> {
    if let Some(channel_id) = file.channel_id {
        let is_member = ChannelRepository::new(&state.db)
            .is_channel_member(channel_id, viewer_id)
            .await?;
        if is_member {
            return Ok(());
        }
        return Err(AppError::Forbidden(
            "You do not have access to this file".to_string(),
        ));
    }

    if viewer_id == file.uploader_id || viewer_is_global_admin {
        Ok(())
    } else {
        Err(AppError::Forbidden(
            "You do not have access to this file".to_string(),
        ))
    }
}

/// Authorize a file download and audit denied attempts.
pub(crate) async fn check_file_download_access(
    state: &AppState,
    file: &FileInfo,
    viewer_id: Uuid,
    viewer_is_global_admin: bool,
) -> ApiResult<()> {
    match check_file_access(state, file, viewer_id, viewer_is_global_admin).await {
        Ok(()) => Ok(()),
        Err(err) => {
            if matches!(err, AppError::Forbidden(_)) {
                let _ = audit(
                    &state.db,
                    Some(viewer_id),
                    AuditAction::FileDownloadDenied,
                    "file",
                    Some(file.id),
                    serde_json::json!({
                        "file_name": file.name,
                        "channel_id": file.channel_id,
                    }),
                )
                .await;
            }
            Err(err)
        }
    }
}

/// Sanitize a filename for an HTTP quoted-string header value.
pub(crate) fn content_disposition_filename(filename: &str) -> String {
    filename
        .chars()
        .map(|ch| match ch {
            '"' | '\\' | ';' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .collect()
}

/// Build a safe Content-Disposition header for an uploaded file.
///
/// Images may be rendered inline by clients; all other untrusted documents are
/// served as attachments so browsers download rather than execute/render them
/// in the application origin.
pub(crate) fn content_disposition_value(file: &FileInfo) -> String {
    // Only raster image formats accepted by upload validation may render
    // inline. SVG and any other active/unknown document type must download as
    // an attachment so it cannot execute in the application origin.
    let disposition = match file.mime_type.as_str() {
        "image/png" | "image/jpeg" | "image/gif" | "image/webp" => "inline",
        _ => "attachment",
    };
    format!(
        "{}; filename=\"{}\"",
        disposition,
        content_disposition_filename(&file.name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_file(mime_type: &str, name: &str) -> FileInfo {
        FileInfo {
            id: Uuid::new_v4(),
            uploader_id: Uuid::new_v4(),
            channel_id: None,
            post_id: None,
            name: name.to_string(),
            key: "files/test".to_string(),
            mime_type: mime_type.to_string(),
            size: 1,
            backend: "s3".to_string(),
            width: None,
            height: None,
            has_thumbnail: false,
            thumbnail_key: None,
            sha256: None,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn documents_are_served_as_attachments() {
        let file = sample_file("text/plain", "notes.txt");
        assert_eq!(
            content_disposition_value(&file),
            "attachment; filename=\"notes.txt\""
        );

        let pdf = sample_file("application/pdf", "report.pdf");
        assert_eq!(
            content_disposition_value(&pdf),
            "attachment; filename=\"report.pdf\""
        );
    }

    #[test]
    fn images_are_served_inline() {
        for (mime, name) in [
            ("image/png", "photo.png"),
            ("image/jpeg", "photo.jpg"),
            ("image/gif", "photo.gif"),
            ("image/webp", "photo.webp"),
        ] {
            let file = sample_file(mime, name);
            assert_eq!(
                content_disposition_value(&file),
                format!("inline; filename=\"{name}\"")
            );
        }
    }

    #[test]
    fn active_or_unknown_image_types_are_served_as_attachments() {
        let svg = sample_file("image/svg+xml", "vector.svg");
        assert_eq!(
            content_disposition_value(&svg),
            "attachment; filename=\"vector.svg\""
        );

        let unknown = sample_file("image/x-unknown", "blob.bin");
        assert_eq!(
            content_disposition_value(&unknown),
            "attachment; filename=\"blob.bin\""
        );
    }

    #[test]
    fn filenames_are_sanitized_for_quoted_headers() {
        let file = sample_file("text/plain", "bad\";name\r\n.txt");
        assert_eq!(
            content_disposition_value(&file),
            "attachment; filename=\"bad__name__.txt\""
        );
    }
}
