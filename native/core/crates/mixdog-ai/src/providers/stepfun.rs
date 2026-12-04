#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepFunHost {
    China,
    Global,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepFunChannel {
    PayAsYouGo,
    StepPlan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Currency {
    Usd,
    Cny,
}

impl Currency {
    pub fn code(self) -> &'static str {
        match self {
            Self::Usd => "USD",
            Self::Cny => "CNY",
        }
    }
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Usd => "$",
            Self::Cny => "¥",
        }
    }
}

pub const DEFAULT_BASE_URL: &str = "https://api.stepfun.ai/step_plan/v1";
pub const UNSUPPORTED_BASE_URL: &str = "Unsupported StepFun base URL; use the exact global or China /v1 or /step_plan/v1 endpoint.";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepFunRoute {
    pub host: StepFunHost,
    pub channel: StepFunChannel,
    pub base_url: String,
}

impl StepFunRoute {
    pub fn from_base_url(raw: &str) -> Result<Self, String> {
        let base_url = raw.strip_suffix('/').unwrap_or(raw).to_owned();
        if base_url.ends_with('/') {
            return Err(UNSUPPORTED_BASE_URL.into());
        }
        let (host, channel) = match base_url.as_str() {
            "https://api.stepfun.ai/step_plan/v1" => (StepFunHost::Global, StepFunChannel::StepPlan),
            "https://api.stepfun.ai/v1" => (StepFunHost::Global, StepFunChannel::PayAsYouGo),
            "https://api.stepfun.com/step_plan/v1" => (StepFunHost::China, StepFunChannel::StepPlan),
            "https://api.stepfun.com/v1" => (StepFunHost::China, StepFunChannel::PayAsYouGo),
            _ => return Err(UNSUPPORTED_BASE_URL.into()),
        };
        Ok(Self { host, channel, base_url })
    }

    pub fn origin(&self) -> &str {
        if self.host == StepFunHost::China { "https://api.stepfun.com" } else { "https://api.stepfun.ai" }
    }
    pub fn currency(&self) -> Currency {
        if self.host == StepFunHost::China { Currency::Cny } else { Currency::Usd }
    }
    pub fn usage_url(&self) -> String {
        match self.channel {
            StepFunChannel::StepPlan => format!("{}/step_plan/v1/usage", self.origin()),
            StepFunChannel::PayAsYouGo => format!("{}/v1/accounts", self.origin()),
        }
    }
    pub fn catalog_id(&self) -> &'static str {
        match (self.host, self.channel) {
            (StepFunHost::China, StepFunChannel::PayAsYouGo) => "stepfun",
            (StepFunHost::Global, StepFunChannel::PayAsYouGo) => "stepfun-ai",
            (StepFunHost::China, StepFunChannel::StepPlan) => "stepfun-step-plan",
            (StepFunHost::Global, StepFunChannel::StepPlan) => "stepfun-ai-step-plan",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_default_model_uses_responses_and_offers_chat_without_messages() {
        let profile = crate::providers::compat::profile::CompatProfile::stepfun();
        assert_eq!(profile.default_model, "step-5");
        assert_eq!(profile.default_wire, crate::providers::compat::profile::Wire::Responses);
        assert!(profile.wires.offered.contains(&crate::providers::compat::profile::Wire::Chat));
        assert!(!profile.wires.offered.contains(&crate::providers::compat::profile::Wire::Messages));
        assert_eq!(profile.credential, crate::providers::compat::profile::CredentialKind::StaticKey { reauth_on_401: true });
    }

    #[test]
    fn routes_accept_only_the_four_documented_urls() {
        for (url, host, channel, currency) in [
            (DEFAULT_BASE_URL, StepFunHost::Global, StepFunChannel::StepPlan, Currency::Usd),
            ("https://api.stepfun.ai/v1/", StepFunHost::Global, StepFunChannel::PayAsYouGo, Currency::Usd),
            ("https://api.stepfun.com/step_plan/v1", StepFunHost::China, StepFunChannel::StepPlan, Currency::Cny),
            ("https://api.stepfun.com/v1", StepFunHost::China, StepFunChannel::PayAsYouGo, Currency::Cny),
        ] {
            let route = StepFunRoute::from_base_url(url).unwrap();
            assert_eq!((route.host, route.channel, route.currency()), (host, channel, currency));
            assert!(!route.base_url.ends_with('/'));
        }
        assert_eq!(StepFunRoute::from_base_url(DEFAULT_BASE_URL).unwrap().catalog_id(), "stepfun-ai-step-plan");
        assert_eq!(StepFunRoute::from_base_url("https://api.stepfun.ai/v1").unwrap().catalog_id(), "stepfun-ai");
        assert_eq!(StepFunRoute::from_base_url("https://api.stepfun.com/step_plan/v1").unwrap().catalog_id(), "stepfun-step-plan");
        assert_eq!(StepFunRoute::from_base_url("https://api.stepfun.com/v1").unwrap().catalog_id(), "stepfun");
        for url in ["https://api.stepfun.ai", "http://api.stepfun.ai/v1", "https://api.stepfun.ai/v2", "https://api.stepfun.ai/v1//", "https://example.com/v1"]
        {
            assert_eq!(StepFunRoute::from_base_url(url).unwrap_err(), UNSUPPORTED_BASE_URL);
        }
    }
}
