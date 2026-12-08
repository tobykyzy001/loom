//! Versioned, exact-decimal Live/Agent budget contracts.
//!
//! USD values remain decimal strings on the wire. Integer micro-USD conversion is
//! used only for validation and central comparisons; floating point is never used.

use serde::{Deserialize, Serialize};

use crate::error::{ProtocolError, ProtocolResult};

pub const BUDGET_POLICY_SCHEMA_V1: &str = "loom.budget-policy.v1";
pub const BUDGET_USAGE_SCHEMA_V1: &str = "loom.budget-usage.v1";
pub const USD_MICROS_PER_UNIT: i64 = 1_000_000;
pub const MAX_POLICY_USD_MICROS: i64 = 1_000_000_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BudgetPolicy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens_per_ticket: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_daily_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cost_per_ticket: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_daily_cost: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tool_turns: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u64>,
}

impl BudgetPolicy {
    pub fn validate(&self) -> ProtocolResult<()> {
        if self.is_empty() {
            return Err(ProtocolError::InvalidBudget(
                "at least one bounded budget limit is required",
            ));
        }
        validate_bounded_integer(self.max_tokens_per_ticket, 1, 1_000_000)?;
        validate_bounded_integer(self.max_daily_tokens, 1, 10_000_000)?;
        validate_bounded_integer(self.max_tool_turns, 1, 100)?;
        validate_bounded_integer(self.max_retries, 0, 20)?;
        for value in [
            self.max_cost_per_ticket.as_deref(),
            self.max_daily_cost.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            let micros = parse_usd_micros(value)?;
            if !(1..=MAX_POLICY_USD_MICROS).contains(&micros) {
                return Err(ProtocolError::InvalidBudget(
                    "USD limits must be between 0.000001 and 1000 with at most six decimal places",
                ));
            }
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    pub fn max_cost_per_ticket_micros(&self) -> ProtocolResult<Option<i64>> {
        self.max_cost_per_ticket
            .as_deref()
            .map(parse_usd_micros)
            .transpose()
    }

    pub fn max_daily_cost_micros(&self) -> ProtocolResult<Option<i64>> {
        self.max_daily_cost
            .as_deref()
            .map(parse_usd_micros)
            .transpose()
    }
}

fn validate_bounded_integer(value: Option<u64>, min: u64, max: u64) -> ProtocolResult<()> {
    if value.is_some_and(|value| !(min..=max).contains(&value)) {
        return Err(ProtocolError::InvalidBudget(
            "integer budget limit is outside its inclusive bounded range",
        ));
    }
    Ok(())
}

/// Exact base-10 parser shared by policy validation and storage comparisons.
/// Policy additionally enforces its 0.000001..=1000 range separately.
pub fn parse_usd_micros(value: &str) -> ProtocolResult<i64> {
    if value.is_empty() || value.len() > 40 || value.trim() != value {
        return Err(ProtocolError::InvalidBudget(
            "USD must be a nonempty strict decimal string",
        ));
    }
    let (whole, fraction) = value.split_once('.').unwrap_or((value, ""));
    if whole.is_empty()
        || (value.contains('.') && fraction.is_empty())
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || (whole.len() > 1 && whole.starts_with('0'))
        || fraction.len() > 6
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || value.matches('.').count() > 1
    {
        return Err(ProtocolError::InvalidBudget(
            "USD must use canonical unsigned decimal notation with at most six decimal places",
        ));
    }
    let whole = whole
        .parse::<i128>()
        .map_err(|_| ProtocolError::InvalidBudget("USD value is too large"))?;
    let fraction = if fraction.is_empty() {
        0
    } else {
        fraction
            .parse::<i128>()
            .map_err(|_| ProtocolError::InvalidBudget("USD fraction is invalid"))?
            * 10_i128.pow(6 - fraction.len() as u32)
    };
    let micros = whole
        .checked_mul(USD_MICROS_PER_UNIT as i128)
        .and_then(|whole| whole.checked_add(fraction))
        .ok_or(ProtocolError::InvalidBudget("USD value is too large"))?;
    i64::try_from(micros).map_err(|_| ProtocolError::InvalidBudget("USD value is too large"))
}

pub fn format_usd_micros(micros: i64) -> String {
    let sign = if micros < 0 { "-" } else { "" };
    let absolute = i128::from(micros).abs();
    format!(
        "{sign}{}.{:06}",
        absolute / i128::from(USD_MICROS_PER_UNIT),
        absolute % i128::from(USD_MICROS_PER_UNIT)
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageCostSource {
    Estimated,
    ProviderReported,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BudgetUsage {
    pub tokens: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tool_turns: u64,
    pub retries: u64,
    /// `None` is unknown, never an implicit zero. A known zero is "0" or "0.000000".
    pub cost_usd: Option<String>,
    pub cost_source: Option<UsageCostSource>,
    /// Server-derived UTC-day aggregate. Read-only in non-negative decimal units.
    pub daily_tokens: Option<u64>,
    /// Server-derived aggregate for the current UTC accounting day. Workers must not submit it.
    pub daily_cost_usd: Option<String>,
}

impl BudgetUsage {
    pub fn validate_delta(&self) -> ProtocolResult<()> {
        if self.tokens != self.input_tokens.saturating_add(self.output_tokens) {
            return Err(ProtocolError::InvalidBudget(
                "tokens must equal input_tokens plus output_tokens",
            ));
        }
        if self.daily_tokens.is_some() || self.daily_cost_usd.is_some() {
            return Err(ProtocolError::InvalidBudget(
                "daily_tokens/daily_cost_usd are read-only and cannot be submitted as usage delta",
            ));
        }
        if self.cost_source.is_none() {
            return Err(ProtocolError::InvalidBudget(
                "cost_source is required even when cost_usd is unknown",
            ));
        }
        if let Some(cost) = &self.cost_usd {
            parse_usd_micros(cost)?;
        }
        for value in [
            self.tokens,
            self.input_tokens,
            self.output_tokens,
            self.tool_turns,
            self.retries,
        ] {
            i64::try_from(value)
                .map_err(|_| ProtocolError::InvalidBudget("usage counter exceeds SQLite range"))?;
        }
        Ok(())
    }

    pub fn cost_micros(&self) -> ProtocolResult<Option<i64>> {
        self.cost_usd.as_deref().map(parse_usd_micros).transpose()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetExceededReason {
    TicketTokens,
    DailyTokens,
    TicketCost,
    DailyCost,
    ToolTurns,
    Retries,
    CostUnknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn valid_policy() -> BudgetPolicy {
        serde_json::from_value(json!({
            "max_tokens_per_ticket": 1000,
            "max_daily_tokens": 10_000,
            "max_cost_per_ticket": "1.25",
            "max_daily_cost": "1000.000000",
            "max_tool_turns": 4,
            "max_retries": 0
        }))
        .unwrap()
    }

    #[test]
    fn policy_has_strict_integer_and_decimal_bounds() {
        let policy = valid_policy();
        policy.validate().unwrap();
        assert_eq!(
            policy.max_cost_per_ticket_micros().unwrap(),
            Some(1_250_000)
        );
        assert_eq!(format_usd_micros(1_250_000), "1.250000");
        for invalid in [
            json!({"max_tokens_per_ticket": 0}),
            json!({"max_tokens_per_ticket": 1_000_001}),
            json!({"max_daily_tokens": 0}),
            json!({"max_daily_tokens": 10_000_001}),
            json!({"max_tool_turns": 101}),
            json!({"max_retries": 21}),
            json!({"max_cost_per_ticket": "0"}),
            json!({"max_cost_per_ticket": "1000.000001"}),
            json!({"max_cost_per_ticket": "01.0"}),
            json!({"max_cost_per_ticket": "1e-6"}),
            json!({"max_cost_per_ticket": " 1.0"}),
            json!({"max_cost_per_ticket": "1.0000000"}),
            json!({"max_cost_per_ticket": "1."}),
            json!({"max_cost_per_ticket": 1.0}),
            json!({"unknown": 1}),
            json!({}),
        ] {
            let result = serde_json::from_value::<BudgetPolicy>(invalid.clone())
                .map_err(|error| error.to_string())
                .and_then(|policy| policy.validate().map_err(|error| error.to_string()));
            assert!(result.is_err(), "accepted invalid policy {invalid}");
        }
    }

    #[test]
    fn daily_token_limit_is_optional_bounded_and_backward_compatible() {
        let legacy: BudgetPolicy = serde_json::from_value(json!({
            "max_tokens_per_ticket": 1000
        }))
        .unwrap();
        assert_eq!(legacy.max_daily_tokens, None);
        legacy.validate().unwrap();
        assert_eq!(
            serde_json::to_value(&legacy).unwrap(),
            json!({"max_tokens_per_ticket": 1000})
        );

        for limit in [1, 10_000_000] {
            let daily_only: BudgetPolicy =
                serde_json::from_value(json!({"max_daily_tokens": limit})).unwrap();
            assert!(!daily_only.is_empty());
            daily_only.validate().unwrap();
            assert_eq!(
                serde_json::to_value(daily_only).unwrap(),
                json!({"max_daily_tokens": limit})
            );
        }
    }

    #[test]
    fn usage_distinguishes_unknown_cost_from_a_known_zero() {
        let unknown: BudgetUsage = serde_json::from_value(json!({
            "tokens": 3, "input_tokens": 2, "output_tokens": 1,
            "cost_usd": null, "cost_source": "estimated"
        }))
        .unwrap();
        unknown.validate_delta().unwrap();
        assert_eq!(unknown.cost_micros().unwrap(), None);
        let encoded = serde_json::to_value(&unknown).unwrap();
        assert_eq!(encoded["cost_usd"], serde_json::Value::Null);
        assert_eq!(encoded["daily_tokens"], serde_json::Value::Null);
        assert_eq!(encoded["daily_cost_usd"], serde_json::Value::Null);

        let zero: BudgetUsage = serde_json::from_value(json!({
            "cost_usd": "0.000000", "cost_source": "provider_reported"
        }))
        .unwrap();
        zero.validate_delta().unwrap();
        assert_eq!(zero.cost_micros().unwrap(), Some(0));
    }

    #[test]
    fn budget_state_is_terminal_and_does_not_alias_other_report_evidence() {
        assert_eq!(
            crate::state::M0StateMachine::project_report(
                crate::domain::ReportStatus::BudgetExceeded
            ),
            crate::domain::TicketStatus::BudgetExceeded
        );
        assert_ne!(
            crate::state::M0StateMachine::project_report(crate::domain::ReportStatus::Cancelled),
            crate::domain::TicketStatus::BudgetExceeded
        );
        assert_ne!(
            crate::state::M0StateMachine::project_report(crate::domain::ReportStatus::Failed),
            crate::domain::TicketStatus::BudgetExceeded
        );
        assert_eq!(
            crate::state::M0StateMachine::project_report(crate::domain::ReportStatus::Unknown),
            crate::domain::TicketStatus::Reconciling
        );
        assert!(crate::domain::TicketStatus::BudgetExceeded.is_terminal());
    }

    #[test]
    fn worker_usage_cannot_inject_daily_totals_or_inconsistent_token_counts() {
        for mut value in [
            json!({"tokens": 2, "input_tokens": 2, "output_tokens": 1, "cost_source":"estimated"}),
            json!({"daily_tokens": 1, "cost_source":"estimated"}),
            json!({"daily_cost_usd":"0.01", "cost_source":"estimated"}),
            json!({"cost_usd":"0.01"}),
        ] {
            let usage: BudgetUsage = serde_json::from_value(value.clone()).unwrap();
            assert!(usage.validate_delta().is_err(), "accepted {value}");
            value["cost_source"] = json!("estimated");
        }
    }
}
