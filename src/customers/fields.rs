use super::{Input, Instant, Reply, State, constraint, issued, validation};
use serde_json::{Value, json};
use std::sync::LazyLock;

// The snapshot declares a string without enumerating supported currencies.
// Local fixture policy, independent of the catalog's custom credit units.
pub(super) const CURRENCIES: &str = "
    AED AFN ALL AMD AOA ARS AUD AWG AZN BAM BBD BDT BGN BHD BIF BMD BND BOB BOV BRL BSD BTN BWP BYN BZD
    CAD CDF CHE CHF CHW CLF CLP CNY COP COU CRC CUP CVE CZK DJF DKK DOP DZD EGP ERN ETB EUR FJD FKP
    GBP GEL GHS GIP GMD GNF GTQ GYD HKD HNL HTG HUF IDR ILS INR IQD IRR ISK JMD JOD JPY KES KGS KHR
    KMF KPW KRW KWD KYD KZT LAK LBP LKR LRD LSL LYD MAD MDL MGA MKD MMK MNT MOP MRU MUR MVR MWK MXN
    MXV MYR MZN NAD NGN NIO NOK NPR NZD OMR PAB PEN PGK PHP PKR PLN PYG QAR RON RSD RUB RWF SAR SBD
    SCR SDG SEK SGD SHP SLE SOS SRD SSP STN SVC SYP SZL THB TJS TMT TND TOP TRY TTD TWD TZS UAH UGX
    USD USN UYI UYU UYW UZS VED VES VND VUV WST XAF XAG XAU XBA XBB XBC XBD XCD XCG XDR XOF XPD XPF
    XPT XSU XUA YER ZAR ZMW ZWG";

// EditCustomer omits the email format on individual CC entries.
static EMAIL: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    jsonschema::options()
        .should_validate_formats(true)
        .build(&json!({"type":"string","format":"email"}))
        .unwrap()
});

pub(super) fn new(id: &str, now: Instant, timezone: &str) -> Value {
    json!({
        "id":id, "created_at":now, "external_customer_id":null,
        "timezone":timezone, "currency":null, "balance":"0.00",
        "metadata":{}, "additional_emails":[], "email_delivery":false,
        "shipping_address":null, "billing_address":null,
        "payment_provider_id":null, "payment_provider":null,
        "tax_id":null, "tax_ids":[], "exempt_from_automated_tax":null,
        "auto_collection":false, "auto_issuance":null, "portal_url":null,
        "payment_configuration":null, "reporting_configuration":null,
        "accounting_sync_configuration":null, "automatic_tax_enabled":false,
        "default_payment_method":null, "billing_entity_id":null
    })
}

pub(super) fn apply(
    input: &Input,
    state: &State,
    row: &mut Value,
    body: &Value,
) -> Result<(), Reply> {
    // Both alias routes require a nonempty path segment.
    if body["external_customer_id"] == "" {
        return Err(validation("external_customer_id"));
    }
    let id = row["id"].as_str().unwrap().to_owned();
    for field in ["external_customer_id", "currency"] {
        if let Some(value) = body.get(field) {
            if row[field] == *value {
                continue;
            }
            if !row[field].is_null() {
                return Err(constraint(
                    "Customer alias and currency can only be assigned once",
                ));
            }
            if field == "external_customer_id" {
                if issued(state, &id, true) {
                    return Err(constraint(
                        "Cannot assign alias after usage has been invoiced",
                    ));
                }
            } else if !CURRENCIES.split_whitespace().any(|code| value == code) {
                return Err(validation(field));
            }
            row[field] = value.clone();
        }
    }
    if let Some(zone) = body["timezone"].as_str() {
        if jiff_tzdb::get(zone).is_none() {
            return Err(validation("timezone"));
        }
        row["timezone"] = json!(zone);
    }
    for field in ["name", "email"] {
        if let Some(value) = body.get(field) {
            if value
                .as_str()
                .is_none_or(|s| !(1..=500).contains(&s.chars().count()))
            {
                return Err(validation(field));
            }
            row[field] = value.clone();
        }
    }
    if let Some(emails) = body.get("additional_emails") {
        let cc = emails.as_array().map_or(&[][..], Vec::as_slice);
        if cc.len() >= 50 || cc.iter().any(|v| !EMAIL.is_valid(v)) {
            return Err(validation("additional_emails"));
        }
        row["additional_emails"] = json!(cc);
    }
    if let Some(enabled) = body.get("email_delivery") {
        row["email_delivery"] = json!(enabled == true);
    }
    for field in ["shipping_address", "billing_address"] {
        if let Some(addr) = body.get(field) {
            row[field] = if addr.is_null() {
                Value::Null
            } else {
                json!({"country":addr["country"],"city":addr["city"],"line1":addr["line1"],
                       "line2":addr["line2"],"state":addr["state"],"postal_code":addr["postal_code"]})
            };
        }
    }
    if let Some(patch) = body.get("metadata") {
        let map = row["metadata"].as_object_mut().unwrap();
        if let Some(fields) = patch.as_object() {
            for (key, value) in fields {
                if value.is_null() {
                    map.remove(key);
                } else {
                    map.insert(key.clone(), value.clone());
                }
            }
        } else {
            map.clear();
        }
    }
    tax(row, body)?;
    payment(input, state, row, body)
}

fn tax(row: &mut Value, body: &Value) -> Result<(), Reply> {
    let mut ids = match (body.get("tax_id"), body.get("tax_ids")) {
        (Some(_), Some(_)) => return Err(validation("tax_id and tax_ids")),
        (Some(v), _) if !v.is_null() => vec![v.clone()],
        (_, Some(Value::Array(ids))) if ids.len() > 10 => return Err(validation("tax_ids")),
        (_, Some(Value::Array(ids))) => ids.clone(),
        (None, None) => row["tax_ids"].as_array().unwrap().clone(),
        _ => vec![],
    };
    for tax in &ids {
        let kind = tax["type"].as_str().unwrap();
        let country = tax["country"].as_str().unwrap();
        // Country and type enums are checked independently by the contract.
        let compatible = match kind {
            // CustomerTaxId lists the aggregate EU code only for eu_oss_vat.
            "eu_vat" => "AT BE BG CY CZ DE DK EE ES FI FR GR HR HU IE IT LT LU LV MT NL PL PT RO SE SI SK XI"
                .split_whitespace().any(|code| code == country),
            _ => kind[..2].eq_ignore_ascii_case(country),
        };
        if !compatible || tax["value"].as_str().unwrap().trim().is_empty() {
            return Err(validation("tax_ids"));
        }
    }
    ids.sort_by(|a, b| a["type"].as_str().cmp(&b["type"].as_str()));
    if ids
        .windows(2)
        .any(|pair| pair[0]["type"] == pair[1]["type"])
    {
        return Err(validation("tax_ids"));
    }
    row["tax_id"] = ids.first().cloned().unwrap_or_default();
    row["tax_ids"] = Value::Array(ids);
    if let Some(config) = body.get("tax_configuration") {
        row["exempt_from_automated_tax"] = config["tax_exempt"].clone();
        row["automatic_tax_enabled"] = json!(config["automatic_tax_enabled"] == true);
    }
    Ok(())
}

fn payment(input: &Input, state: &State, row: &mut Value, body: &Value) -> Result<(), Reply> {
    let previously_linked = row["payment_provider"].is_string();
    for field in [
        "payment_provider",
        "payment_provider_id",
        "payment_configuration",
        "reporting_configuration",
        "auto_issuance",
        "billing_entity_id",
    ] {
        if let Some(value) = body.get(field) {
            row[field] = value.clone();
        }
    }
    let provider = row["payment_provider"].as_str();
    if provider.is_some() != row["payment_provider_id"].is_string()
        || row["payment_provider_id"] == ""
    {
        return Err(validation("payment_provider and payment_provider_id"));
    }
    if let Some(name) = provider
        && input.fixture["mode"] == "live"
        && input
            .providers
            .get(name)
            .is_none_or(|p| p != true && p["configured"] != true)
    {
        return Err(constraint("Payment provider not configured"));
    }
    if let Some(flag) = body["auto_collection"].as_bool() {
        row["auto_collection"] = json!(flag);
    } else if body.get("auto_collection").is_some() || previously_linked != provider.is_some() {
        row["auto_collection"] = json!(provider.is_some());
    }
    if let Some(config) = body.get("accounting_sync_configuration") {
        row["accounting_sync_configuration"] = if config.is_null() {
            Value::Null
        } else {
            json!({"excluded":config["excluded"] == true,
                "accounting_providers":config["accounting_providers"].as_array().cloned().unwrap_or_default()})
        };
    }
    if let Some(id) = body["billing_entity_id"].as_str()
        && state
            .resources
            .get(&format!("customer.billing_entity.{id}"))
            .is_none_or(|v| v["active"] != true)
    {
        return Err(constraint("Active billing entity required"));
    }
    if let Some(method) = body.get("default_payment_method_id") {
        row["default_payment_method"] = if let Some(id) = method.as_str() {
            let Some(value) = state
                .resources
                .get(&format!("customer.payment_method.{id}"))
                .filter(|value| value["customer_id"] == row["id"])
            else {
                return Err(constraint("Customer payment method required"));
            };
            let mut method = value.clone();
            method["default"] = json!(true);
            method
        } else {
            Value::Null
        };
    }
    Ok(())
}
