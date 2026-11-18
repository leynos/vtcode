//! Model identifier normalization, error mapping and HTTP response handling.

use crate::error_display::format_llm_error;
use crate::provider::{LLMError, LLMErrorMetadata, LLMResponse};
use crate::providers::common::parse_response_openai_format;
use crate::providers::error_handling::format_parse_error;
use diapason_commons::sanitizer::sanitize_provider_diagnostic;
use diapason_config::constants::models;
use reqwest::{Response, StatusCode};
use serde_json::Value;

use super::HuggingFaceProvider;
use super::PROVIDER_NAME;

impl HuggingFaceProvider {
    pub(super) fn normalize_model_id(&self, model: &str) -> Result<String, LLMError> {
        let model = model.trim();
        let lower = model.to_ascii_lowercase();

        if lower.starts_with(&models::huggingface::STEP_3_5_FLASH_BASE.to_ascii_lowercase()) {
            if !model.contains(':') {
                return Ok(format!(
                    "{}:{}",
                    models::huggingface::STEP_3_5_FLASH_BASE,
                    models::huggingface::STEP_3_5_FLASH_PROVIDER
                ));
            }
            if let Some((base, provider)) = model.rsplit_once(':')
                && provider.eq_ignore_ascii_case("fastest")
            {
                return Ok(format!("{}:{}", base, models::huggingface::STEP_3_5_FLASH_PROVIDER));
            }
        }

        if lower.contains("minimax-m2") && !model.contains(':') {
            return Err(LLMError::Provider {
                message: format_llm_error(
                    PROVIDER_NAME,
                    "MiniMax models require explicit provider selection (:novita suffix). \n                    Use 'MiniMaxAI/MiniMax-M2.5:novita'.",
                ),
                metadata: None,
            });
        }

        if lower.contains("glm-5") && !model.contains(':') {
            return Err(LLMError::Provider {
                message: format_llm_error(
                    PROVIDER_NAME,
                    "GLM models require explicit provider selection on HuggingFace.",
                ),
                metadata: None,
            });
        }

        Ok(model.to_string())
    }

    pub(super) fn format_error(&self, status: StatusCode, body: &str) -> LLMError {
        let message = if body.contains("\"code\":\"model_not_supported\"")
            && body.contains(models::huggingface::STEP_3_5_FLASH_BASE)
        {
            format!(
                "HuggingFace API error ({}): Step 3.5 Flash requires the '{}' provider. \
Enable that provider in your HuggingFace Inference Providers settings, or switch to another model.",
                status,
                models::huggingface::STEP_3_5_FLASH_PROVIDER
            )
        } else {
            format!("HuggingFace API error ({status}): {body}")
        };

        LLMError::Provider {
            message: format_llm_error(PROVIDER_NAME, &message),
            metadata: Some(LLMErrorMetadata::new(
                PROVIDER_NAME,
                Some(status.as_u16()),
                None,
                None,
                None,
                None,
                Some(sanitize_provider_diagnostic(body.as_bytes())),
            )),
        }
    }

    pub(super) async fn parse_response(
        &self,
        response: Response,
        model: String,
        use_responses_api: bool,
    ) -> Result<LLMResponse, LLMError> {
        let status = response.status();

        if !status.is_success() {
            let body = crate::providers::common::read_provider_error_body(response).await;
            return Err(self.format_error(status, &body));
        }

        let json: Value = response.json().await.map_err(|err| format_parse_error(PROVIDER_NAME, &err))?;

        if use_responses_api {
            if json.get("output").is_some() {
                return Self::parse_responses_api_format(&json, model);
            }
        }

        parse_response_openai_format::<fn(&Value, &Value) -> Option<String>>(json, PROVIDER_NAME, model, false, None)
    }

    pub(super) fn available_models() -> Vec<String> {
        models::huggingface::SUPPORTED_MODELS.iter().map(|s| s.to_string()).collect()
    }

    pub(super) fn get_endpoint(&self, use_responses_api: bool) -> String {
        let base = self.base_url.trim_end_matches('/');
        if use_responses_api {
            format!("{base}/responses")
        } else {
            super::common::chat_completions_url(base)
        }
    }
}
