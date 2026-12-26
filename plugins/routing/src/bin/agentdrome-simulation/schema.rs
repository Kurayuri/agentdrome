use super::input::{INTENTS, LIMIT, MAX_AT, MAX_COUNT, MAX_POOL, REQUESTS};
use serde_json::{Value, json};

pub fn input() -> Value {
    let id = json!({"type":"integer","minimum":1,"maximum":LIMIT});
    let at = json!({"type":"integer","minimum":0,"maximum":MAX_AT});
    let size = json!({"type":"integer","minimum":0,"maximum":MAX_POOL});
    let count = json!({"type":"integer","minimum":0,"maximum":MAX_COUNT});
    let protocol = json!({"type":"string","enum":["responses","chat","anthropic","gemini"]});
    let model =
        json!({"type":"string","minLength":1,"maxLength":160,"pattern":"^[a-zA-Z0-9_./:-]+$"});
    let intent = json!({"type":"string","enum":INTENTS});
    let rate = json!({"type":["string","null"],"pattern":"^[0-9]{1,7}([.][0-9]{1,12})?$"});
    let prices = json!({"type":["object","null"],"additionalProperties":false,
        "properties":{"input":rate,"output":rate,"cache_read":rate,"cache_write":rate}});
    let pool = json!({"type":"object","additionalProperties":false,
        "required":["id","since","spent","remaining","reset_at"],
        "properties":{"id":id,"since":at,"spent":size,"remaining":size,"reset_at":at}});
    let candidate = json!({"type":"object","additionalProperties":false,
        "required":["id","model","protocol","intents"],"properties":{
            "id":id,"protocol":protocol,"model":model,
            "intents":{"type":"array","items":intent,"minItems":1,"maxItems":4,"uniqueItems":true},
            "health":{"type":"string","enum":["healthy","unknown","unhealthy"],"default":"unknown"},
            "failures":{"type":"integer","minimum":0,"maximum":u32::MAX,"default":0},
            "last_failure_at":{"type":["integer","null"],"minimum":0,"maximum":MAX_AT},
            "pool_id":{"type":["integer","null"],"minimum":1,"maximum":LIMIT},
            "rates":prices}});
    let request = json!({"type":"object","additionalProperties":false,
        "required":["at","protocol","model","intent","input","output"],"properties":{
            "at":at,"protocol":protocol,"model":model,"intent":intent,
            "alternatives":{"type":"array","maxItems":LIMIT-1,"items":model,"uniqueItems":true},
            "input":count,"output":count,"cache_read":count,"cache_write":count}});
    json!({"type":"object","additionalProperties":false,"required":["version","fixed","candidates","requests"],
    "properties":{
        "version":{"type":"integer","enum":[1],"default":1},
        "fixed":{"title":"固定候选编号","type":"integer","minimum":1,"maximum":LIMIT},
        "candidates":{"title":"合成候选","type":"array","minItems":1,"maxItems":LIMIT,"items":candidate},
        "pools":{"title":"模拟额度池","type":"array","maxItems":LIMIT,"items":pool},
        "requests":{"title":"合成请求","type":"array","minItems":1,"maxItems":REQUESTS,"items":request},
    }})
}

pub fn output() -> Value {
    let count = json!({"type":"integer","minimum":0,"maximum":REQUESTS});
    let evidence = json!({"type":"object","additionalProperties":false,
    "required":["id","reason","quota","pressure_bps","remaining"],
    "properties":{
        "id":{"type":"integer","minimum":1,"maximum":LIMIT},"reason":{"type":"string"},
        "quota":{"enum":["within","ahead","insufficient","unknown","expired"]},
        "pressure_bps":{"type":["integer","null"],"minimum":-10000,"maximum":10000},
        "remaining":{"type":["integer","null"],"minimum":0,"maximum":MAX_POOL}
    }});
    let decision = json!({"type":"object","additionalProperties":false,
    "required":["index","provider_id","model","reason","estimated_usd","candidates"],
    "properties":{
        "index":{"type":"integer","minimum":0,"maximum":REQUESTS-1},
        "provider_id":{"type":["integer","null"],"minimum":1,"maximum":LIMIT},
        "model":{"type":["string","null"]},"reason":{"type":"string"},
        "estimated_usd":{"type":["string","null"]},
        "candidates":{"type":"array","minItems":1,"maxItems":LIMIT,"items":evidence}
    }});
    let policy = json!({"type":"object","additionalProperties":false,
    "required":["policy","selected","stopped","switches","estimated_usd","unknown_requests",
                "unknown_quota_requests","over_quota_requests","decisions"],
    "properties":{
        "policy":{"enum":["fixed","ordered","adaptive"]},
        "selected":count,"stopped":count,"switches":count,"estimated_usd":{"type":"string"},
        "unknown_requests":count,"unknown_quota_requests":count,"over_quota_requests":count,
        "decisions":{"type":"array","minItems":1,"maxItems":REQUESTS,"items":decision}
    }});
    json!({"type":"object","additionalProperties":false,"required":["version","network","policies"],
        "properties":{"version":{"enum":[1]},"network":{"enum":[false]},
            "policies":{"type":"array","minItems":3,"maxItems":3,"items":policy}}})
}
