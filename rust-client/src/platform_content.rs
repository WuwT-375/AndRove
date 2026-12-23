use crate::allocation::{RobloxSession, SessionError};
use serde_json::{json, Value};

const BOUNDARY: &str = "-------PublishServiceCreateAsset";
const CREATE_PATH: &str = "/assets/user-auth/v1/assets";

pub(crate) struct PlatformContentRequest {
    pub asset_type: i64,
    pub name: String,
    pub description: String,
    pub creator_type: i64,
    pub creator_id: u64,
    pub bytes: Vec<u8>,
    pub additional_parameters: Option<Value>,
    pub update_target: Option<u64>,
}

fn asset_type(value: i64) -> Option<(&'static str, &'static str)> {
    match value {
        1 => Some(("Image", "image/png")),
        3 => Some(("Audio", "audio/ogg")),
        4 => Some(("Mesh", "model/x-file-mesh-data")),
        10 => Some(("Model", "model/x-rbxm")),
        24 => Some(("Package", "model/x-rbxm")),
        38 => Some(("Place", "model/x-rbxm")),
        _ => None,
    }
}

fn part(body: &mut Vec<u8>, name: &str, value: &[u8]) {
    body.extend_from_slice(format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes());
    body.extend_from_slice(value);
    body.extend_from_slice(b"\r\n");
    // Only the final file part may terminate the multipart body.
}

pub(crate) fn encode_multipart(request: &PlatformContentRequest) -> Result<(String, Vec<u8>), SessionError> {
    let Some((asset_type, mime)) = asset_type(request.asset_type) else {
        return Err(SessionError::new("unsupported asset type"));
    };
    if request.name.is_empty()
        || request.name.len() > 1024
        || request.description.len() > 16 * 1024
        || request.creator_id == 0
        || !matches!(request.creator_type, 0 | 1)
        || request.bytes.is_empty()
    {
        return Err(SessionError::new("invalid asset creation parameters"));
    }
    let creator_key = if request.creator_type == 0 { "userId" } else { "groupId" };
    let mut metadata = json!({
        "assetType": asset_type,
        "displayName": request.name,
        "description": request.description,
        "creationContext": {"creator": {creator_key: request.creator_id}},
    });
    if let Some(id) = request.update_target {
        metadata["assetId"] = json!(id);
    }
    let mut body = Vec::with_capacity(request.bytes.len() + 4096);
    part(&mut body, "request", &serde_json::to_vec(&metadata).map_err(|_| SessionError::new("Asset metadata could not be encoded"))?);
    if let Some(parameters) = &request.additional_parameters {
        part(&mut body, "additionalParameters", &serde_json::to_vec(parameters).map_err(|_| SessionError::new("Asset parameters could not be encoded"))?);
    }
    body.extend_from_slice(format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"fileContent\"; filename=\"contentToUpload\"\r\nContent-Type: {mime}\r\n\r\n").as_bytes());
    body.extend_from_slice(&request.bytes);
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={BOUNDARY}"), body))
}

pub(crate) fn create_platform_content(
    session: &mut RobloxSession,
    request: PlatformContentRequest,
) -> Result<String, SessionError> {
    if request.asset_type == 1 {
        let (mime, _, _) = crate::render_assets::image_info(&request.bytes)
            .map_err(|_| SessionError::new("Image content is not valid PNG"))?;
        if mime != "image/png" {
            return Err(SessionError::new("Image content is not valid PNG"));
        }
    }
    if request.asset_type == 3 && !request.bytes.starts_with(b"OggS") {
        return Err(SessionError::new("Audio content is not valid OGG"));
    }
    if request.asset_type == 4 && !request.bytes.starts_with(b"version ") {
        return Err(SessionError::new("Mesh content is not a supported Roblox mesh"));
    }
    let (content_type, body) = encode_multipart(&request)?;
    let (method, path) = match request.update_target {
        Some(id) => ("PUT", format!("{CREATE_PATH}/{id}")),
        None => ("POST", CREATE_PATH.to_owned()),
    };
    let response = session.request_bytes("apis.roblox.com", &path, method, &content_type, &body)?;
    if response.challenge_present || !matches!(response.http_status, 200 | 201) {
        return Err(SessionError::new("Asset creation failed"));
    }
    let id = response
        .data
        .as_ref()
        .and_then(|data| data.get("assetId"))
        .and_then(Value::as_u64)
        .filter(|id| *id > 0)
        .ok_or_else(|| SessionError::new("Asset creation returned an invalid response"))?;
    Ok(format!("rbxassetid://{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_png_image_is_rejected_before_upload() {
        let (mut session, _) = crate::allocation::tests::mock_session(Vec::new());
        let error = create_platform_content(&mut session, PlatformContentRequest {
            asset_type: 1,
            name: "Image".into(),
            description: String::new(),
            creator_type: 0,
            creator_id: 42,
            bytes: b"not a PNG".to_vec(),
            additional_parameters: None,
            update_target: None,
        }).unwrap_err();
        assert_eq!(error.to_string(), "Image content is not valid PNG");
    }

    #[test]
    fn invalid_audio_and_mesh_are_rejected_before_upload() {
        let (mut session, _) = crate::allocation::tests::mock_session(Vec::new());
        for (asset_type, bytes, expected) in [
            (3, &b"not an OGG"[..], "Audio content is not valid OGG"),
            (4, &b"not a mesh"[..], "Mesh content is not a supported Roblox mesh"),
        ] {
            let error = create_platform_content(&mut session, PlatformContentRequest {
                asset_type,
                name: "Asset".into(),
                description: String::new(),
                creator_type: 0,
                creator_id: 42,
                bytes: bytes.to_vec(),
                additional_parameters: None,
                update_target: None,
            }).unwrap_err();
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn multipart_uses_native_part_names_and_metadata() {
        let request = PlatformContentRequest {
            asset_type: 10,
            name: "Model".into(),
            description: "Created with CreatePlatformContentAsync".into(),
            creator_type: 0,
            creator_id: 42,
            bytes: b"<roblox!".to_vec(),
            additional_parameters: Some(json!({"PublishAsPackage":"true"})),
            update_target: None,
        };
        let (content_type, body) = encode_multipart(&request).unwrap();
        assert_eq!(content_type, format!("multipart/form-data; boundary={BOUNDARY}"));
        let text = String::from_utf8_lossy(&body);
        let delimiter = format!("--{BOUNDARY}");
        let parts: Vec<_> = text.split(&delimiter).collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0], "");
        assert!(parts[1].starts_with("\r\nContent-Disposition: form-data; name=\"request\"\r\n\r\n"));
        assert!(parts[2].starts_with("\r\nContent-Disposition: form-data; name=\"additionalParameters\"\r\n\r\n"));
        assert!(parts[3].ends_with("\r\n\r\n<roblox!\r\n"));
        assert_eq!(parts[4], "--\r\n");
        assert!(text.contains("name=\"request\""));
        assert!(text.contains("\"assetType\":\"Model\""));
        assert!(text.contains("\"userId\":42"));
        assert!(text.contains("name=\"additionalParameters\""));
        assert!(text.contains("name=\"fileContent\"; filename=\"contentToUpload\""));
        assert!(text.contains("Content-Type: model/x-rbxm"));
        assert!(text.contains("<roblox!"));
    }
}
