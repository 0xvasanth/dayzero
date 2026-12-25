//! Sites in the local AWS.

use aws_sdk_cloudfront::types::{
    CustomOriginConfig, DefaultCacheBehavior, DistributionConfig, Origin, OriginProtocolPolicy,
    Origins, ViewerProtocolPolicy,
};
use dayzero::cdn::CloudFront;

use crate::common;

/// Create a distribution and return its ID.
pub async fn distribution(cdn: &CloudFront) -> String {
    let origin = Origin::builder()
        .id("o")
        .domain_name("example.com")
        .custom_origin_config(
            CustomOriginConfig::builder()
                .http_port(80)
                .https_port(443)
                .origin_protocol_policy(OriginProtocolPolicy::HttpsOnly)
                .build()
                .unwrap(),
        )
        .build()
        .unwrap();
    let config = DistributionConfig::builder()
        .caller_reference(common::unique("distribution"))
        .comment("")
        .enabled(true)
        .origins(
            Origins::builder()
                .quantity(1)
                .items(origin)
                .build()
                .unwrap(),
        )
        .default_cache_behavior(
            DefaultCacheBehavior::builder()
                .target_origin_id("o")
                .viewer_protocol_policy(ViewerProtocolPolicy::HttpsOnly)
                .build()
                .unwrap(),
        )
        .build()
        .unwrap();
    let created = cdn
        .client()
        .create_distribution()
        .distribution_config(config)
        .send()
        .await
        .unwrap();
    created.distribution.unwrap().id
}
