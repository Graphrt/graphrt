//! AWS Signature Version 4 request signing (header-based and presigned query).
//!
//! The header signer lives in `graphrt-util` (shared with `graphrt-llm`, so the gateway
//! does not link the LLM crate); the presigned query is built here from its parts.

pub use graphrt_util::sigv4::{
    AwsCredentials, SigningRequest, amz_date, authorization, canonical_request, signing_key, uri_encode,
};
pub use graphrt_util::{sha256_hex, to_hex as hex};

/// HMAC-SHA256 (RFC 2104) of `data` under `key`.
pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    graphrt_util::hmac_sha256(key, &[data])
}

/// A presigned request (signature in the query string, SigV4 "query auth").
#[derive(Debug)]
pub struct PresignRequest<'a> {
    pub method: &'a str,
    /// Path exactly as sent on the wire.
    pub path: &'a str,
    /// Unencoded query parameters of the request itself (e.g. `Action`, `Version`).
    pub query: &'a [(&'a str, &'a str)],
    /// Headers that the final request will carry and that are signed. Must include `host`.
    pub headers: &'a [(&'a str, &'a str)],
    pub region: &'a str,
    pub service: &'a str,
    pub amz_date: &'a str,
    pub expires_secs: u32,
}

/// The full, encoded query string of a presigned request (ends with `X-Amz-Signature`).
pub fn presign_query(creds: &AwsCredentials, req: &PresignRequest<'_>) -> String {
    let date = req.amz_date.get(..8).unwrap_or(req.amz_date);
    let scope = format!("{date}/{}/{}/aws4_request", req.region, req.service);
    let credential = format!("{}/{scope}", creds.access_key_id);
    let mut signed: Vec<String> = req.headers.iter().map(|(k, _)| k.to_ascii_lowercase()).collect();
    signed.sort();
    let signed = signed.join(";");
    let expires = req.expires_secs.to_string();
    let mut query: Vec<(&str, &str)> = req.query.to_vec();
    query.push(("X-Amz-Algorithm", "AWS4-HMAC-SHA256"));
    query.push(("X-Amz-Credential", &credential));
    query.push(("X-Amz-Date", req.amz_date));
    query.push(("X-Amz-Expires", &expires));
    query.push(("X-Amz-SignedHeaders", &signed));
    if let Some(token) = &creds.session_token {
        query.push(("X-Amz-Security-Token", token));
    }
    let signing = SigningRequest {
        method: req.method,
        path: req.path,
        query: &query,
        headers: req.headers,
        payload_hash: EMPTY_PAYLOAD_SHA256,
        region: req.region,
        service: req.service,
        amz_date: req.amz_date,
        double_encode_path: true,
    };
    let (canonical, _) = canonical_request(&signing);
    let string_to_sign = format!("AWS4-HMAC-SHA256\n{}\n{scope}\n{}", req.amz_date, sha256_hex(canonical.as_bytes()));
    let key = signing_key(&creds.secret_access_key, date, req.region, req.service);
    let signature = hex(&hmac_sha256(&key, string_to_sign.as_bytes()));
    let mut encoded: Vec<(String, String)> =
        query.iter().map(|(k, v)| (uri_encode(k, false), uri_encode(v, false))).collect();
    encoded.sort();
    let mut out: Vec<String> = encoded.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
    out.push(format!("X-Amz-Signature={signature}"));
    out.join("&")
}

/// SHA-256 of an empty payload.
pub const EMPTY_PAYLOAD_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

#[cfg(test)]
mod tests {
    use super::*;

    fn example_creds() -> AwsCredentials {
        AwsCredentials {
            access_key_id: "AKIDEXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
        }
    }

    #[test]
    fn presigned_iam_list_users_matches_aws_docs() {
        // "Example: signed URL" in the SigV4 query-string documentation.
        let headers =
            [("content-type", "application/x-www-form-urlencoded; charset=utf-8"), ("host", "iam.amazonaws.com")];
        let query = presign_query(
            &example_creds(),
            &PresignRequest {
                method: "GET",
                path: "/",
                query: &[("Action", "ListUsers"), ("Version", "2010-05-08")],
                headers: &headers,
                region: "us-east-1",
                service: "iam",
                amz_date: "20150830T123600Z",
                expires_secs: 60,
            },
        );
        assert_eq!(
            query,
            "Action=ListUsers&Version=2010-05-08&X-Amz-Algorithm=AWS4-HMAC-SHA256\
             &X-Amz-Credential=AKIDEXAMPLE%2F20150830%2Fus-east-1%2Fiam%2Faws4_request&X-Amz-Date=20150830T123600Z\
             &X-Amz-Expires=60&X-Amz-SignedHeaders=content-type%3Bhost\
             &X-Amz-Signature=37ac2f4fde00b0ac9bd9eadeb459b1bbee224158d66e7ae5fcadb70b2d181d02"
        );
    }
}
