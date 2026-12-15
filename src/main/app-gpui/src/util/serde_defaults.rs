use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

fn object_paths(value: &Value, prefix: &str, paths: &mut Vec<String>) {
    let Some(object) = value.as_object() else {
        return;
    };
    for (key, child) in object {
        let path = format!("{prefix}/{}", key.replace('~', "~0").replace('/', "~1"));
        object_paths(child, &path, paths);
        paths.push(path);
    }
}

fn without(fresh: &Value, path: &str) -> Value {
    let (parent, key) = path.rsplit_once('/').expect("path");
    let mut value = fresh.clone();
    value
        .pointer_mut(parent)
        .and_then(Value::as_object_mut)
        .expect("parent object")
        .remove(&key.replace("~1", "/").replace("~0", "~"));
    value
}

pub fn missing_key_mismatches<T>(fresh: &T) -> Vec<String>
where
    T: Serialize + DeserializeOwned + PartialEq,
{
    let encoded = serde_json::to_value(fresh).expect("encode");
    let mut paths = Vec::new();
    object_paths(&encoded, "", &mut paths);
    paths
        .iter()
        .filter_map(
            |path| match serde_json::from_value::<T>(without(&encoded, path)) {
                Ok(loaded) if &loaded == fresh => None,
                Ok(loaded) => Some(format!(
                    "{path}: {} instead of {}",
                    serde_json::to_value(loaded)
                        .expect("encode")
                        .pointer(path)
                        .map_or("nothing".to_owned(), ToString::to_string),
                    encoded.pointer(path).expect("fresh"),
                )),
                Err(error) => Some(format!("{path}: {error}")),
            },
        )
        .collect()
}
