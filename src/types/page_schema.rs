//! What the description of an API says about the parameters of a page.

use std::borrow::Cow;

use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};

use crate::types::{CursorParams, PageParams};

impl<const MAX: u32, const DEFAULT: u32> JsonSchema for PageParams<MAX, DEFAULT> {
    fn schema_name() -> Cow<'static, str> {
        "PageParams".into()
    }

    /// The limits belong to the type, so two of them would share a name with different contents.
    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "properties": {
                "page": {
                    "description": "The page number, from 1",
                    "type": "integer", "minimum": 1, "maximum": u32::MAX, "default": 1,
                },
                "size": {
                    "description": "Items per page",
                    "type": "integer", "minimum": 1, "maximum": MAX, "default": DEFAULT,
                },
            },
        })
    }
}

impl<C, const MAX: u32, const DEFAULT: u32> JsonSchema for CursorParams<C, MAX, DEFAULT> {
    fn schema_name() -> Cow<'static, str> {
        "CursorParams".into()
    }

    fn inline_schema() -> bool {
        true
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": "object",
            "properties": {
                "cursor": {
                    "description": "The `next_cursor` of the page before",
                    "type": "string",
                },
                "size": {
                    "description": "Items per page",
                    "type": "integer", "minimum": 1, "maximum": MAX, "default": DEFAULT,
                },
            },
        })
    }
}

/// Reading them has checked their limits already.
#[cfg(feature = "validator")]
mod checked {
    use validator::{Validate, ValidationErrors};

    use crate::types::{CursorParams, PageParams};

    impl<const MAX: u32, const DEFAULT: u32> Validate for PageParams<MAX, DEFAULT> {
        fn validate(&self) -> Result<(), ValidationErrors> {
            Ok(())
        }
    }

    impl<C, const MAX: u32, const DEFAULT: u32> Validate for CursorParams<C, MAX, DEFAULT> {
        fn validate(&self) -> Result<(), ValidationErrors> {
            Ok(())
        }
    }
}
