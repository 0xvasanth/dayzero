//! An email in the form that SES takes.

use aws_sdk_sesv2::{
    primitives::Blob,
    types::{
        Attachment as SdkAttachment, AttachmentContentDisposition,
        AttachmentContentTransferEncoding, Body, Content, Destination, EmailContent, Message,
        MessageHeader, MessageTag, Template,
    },
};
use serde_json::Value;

use crate::clients::email::check::invalid;
use crate::clients::email::{Attachment, EmailAddress, EmailError, OutgoingEmail};

pub(super) fn destination(email: &OutgoingEmail) -> Destination {
    Destination::builder()
        .set_to_addresses(Some(headers(&email.to)))
        .set_cc_addresses(Some(headers(&email.cc)))
        .set_bcc_addresses(Some(headers(&email.bcc)))
        .build()
}

pub(super) fn headers(addresses: &[EmailAddress]) -> Vec<String> {
    addresses.iter().map(EmailAddress::to_header).collect()
}

pub(super) fn tags(tags: Vec<(String, String)>) -> Result<Vec<MessageTag>, EmailError> {
    tags.into_iter()
        .map(|(name, value)| MessageTag::builder().name(name).value(value).build())
        .collect::<Result<_, _>>()
        .map_err(invalid)
}

/// Subject, body, headers and files. With a template, the first two come from there.
pub(super) fn content(
    email: OutgoingEmail,
    template: Option<(String, Value)>,
) -> Result<EmailContent, EmailError> {
    let files = email
        .attachments
        .into_iter()
        .map(attachment)
        .collect::<Result<Vec<_>, _>>()?;
    let headers = email
        .headers
        .into_iter()
        .map(|(name, value)| MessageHeader::builder().name(name).value(value).build())
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid)?;
    let headers = (!headers.is_empty()).then_some(headers);

    let content = EmailContent::builder();
    if let Some((name, data)) = template {
        let template = Template::builder()
            .template_name(name)
            .template_data(data.to_string())
            .set_headers(headers)
            .set_attachments(Some(files))
            .build();
        return Ok(content.template(template).build());
    }
    let body = Body::builder()
        .set_text(email.text.map(utf8).transpose()?)
        .set_html(email.html.map(utf8).transpose()?)
        .build();
    let message = Message::builder()
        .subject(utf8(email.subject)?)
        .body(body)
        .set_headers(headers)
        .set_attachments(Some(files))
        .build();
    Ok(content.simple(message).build())
}

/// SES assumes ASCII unless told otherwise.
fn utf8(text: String) -> Result<Content, EmailError> {
    Content::builder()
        .data(text)
        .charset("UTF-8")
        .build()
        .map_err(invalid)
}

fn attachment(file: Attachment) -> Result<SdkAttachment, EmailError> {
    let disposition = if file.content_id().is_some() {
        AttachmentContentDisposition::Inline
    } else {
        AttachmentContentDisposition::Attachment
    };
    SdkAttachment::builder()
        .file_name(file.file_name())
        .content_type(file.content_type())
        .content_disposition(disposition)
        .content_transfer_encoding(AttachmentContentTransferEncoding::Base64)
        .set_content_id(file.content_id().map(str::to_owned))
        .raw_content(Blob::new(file.into_bytes()))
        .build()
        .map_err(invalid)
}
