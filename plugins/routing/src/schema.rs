use crate::input::LIMIT;
use serde_json::{Value, json};

pub fn input() -> Value {
    let id = json!({"type":"string","pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"});
    let version = json!({"type":"integer","minimum":1});
    let protocol = json!({"type":"string","enum":["responses","chat","anthropic","gemini"]});
    let model =
        json!({"type":"string","minLength":1,"maxLength":160,"pattern":"^[a-zA-Z0-9_./:-]+$"});
    let grant = json!({"type":"object","additionalProperties":false,"required":["id","revision"],
        "properties":{"id":id,"revision":version}});
    let candidate = json!({"type":"object","additionalProperties":false,
        "required":["id","revision","protocol","model"],"properties":{
            "id":id,"revision":version,"protocol":protocol,"model":model,
            "weight":{"type":"integer","minimum":1,"maximum":1000,"default":1},
            "quota_percent":{"type":["number","null"],"minimum":0,"maximum":100,"title":"剩余额度百分比"},
            "health":{"type":"string","enum":["healthy","unknown","unhealthy"],"default":"unknown"},
            "failures":{"type":"integer","minimum":0,"maximum":u32::MAX,"default":0},
            "last_failure_at":{"type":["integer","null"],"minimum":0}}});
    let attempt = json!({"type":"object","additionalProperties":false,
        "required":["id","revision","state","stream_started","possibly_billed"],"properties":{
            "id":id,"revision":version,
            "state":{"type":"string","enum":["unsubmitted","rejected","submitted","unknown","failed","cancelled","success"]},
            "stream_started":{"type":"boolean"},"possibly_billed":{"type":"boolean"}}});
    json!({"type":"object","additionalProperties":false,
    "required":["version","protocol","model","fixed","authorized","candidates","now"],"properties":{
        "version":{"type":"integer","enum":[1]},
        "protocol":protocol,"model":model,"fixed":id,
        "authorized":{"type":"array","minItems":1,"maxItems":LIMIT,"uniqueItems":true,"items":grant},
        "candidates":{"type":"array","minItems":1,"maxItems":LIMIT,"uniqueItems":true,"items":candidate},
        "now":{"type":"integer","minimum":0,"title":"本次选择时间（Unix 秒）"},
        "allow_retry":{"type":"boolean","default":false},
        "attempts":{"type":"array","maxItems":LIMIT,"uniqueItems":true,"items":attempt},
        "session_hash":{"type":["string","null"],"pattern":"^[0-9a-f]{64}$"},
        "preferred":grant,
        "request_id":{"anyOf":[id,{"type":"null"}]}
    }})
}

pub fn plan() -> Value {
    let routes = json!({"type":"array","maxItems":LIMIT,"items":{
        "type":"object","additionalProperties":false,"required":["id","revision","reason"],
        "properties":{"id":{"type":"string"},"revision":{"type":"integer","minimum":1},
                      "reason":{"type":"string","maxLength":40}}}});
    json!({"type":"object","additionalProperties":false,
        "required":["version","policy","decision","reason","candidates","excluded"],
        "properties":{"version":{"enum":[1]},"policy":{"enum":["fixed","ordered","weighted"]},
            "decision":{"enum":["send","retry","stop"]},"reason":{"type":"string","maxLength":40},
            "candidates":routes,"excluded":routes}})
}

pub fn comparison() -> Value {
    json!({"type":"object","additionalProperties":false,
        "required":["version","policies","network"],"properties":{
            "version":{"enum":[1]},"network":{"enum":[false]},
            "policies":{"type":"array","minItems":3,"maxItems":3,"items":plan()}}})
}
