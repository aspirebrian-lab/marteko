//! One-shot state for pages reloaded by the development server.

use crate::json::{Json, parse};

/// Values kept by a generated page. Whole numbers and decimal bits are stored as text
/// so the snapshot round-trips them without passing through a JSON number.
#[doc(hidden)]
pub trait Value: Sized {
    fn save(&self) -> Json;
    fn restore(value: &Json) -> Option<Self>;
}

macro_rules! text_value {
    ($($ty:ty),*) => {$(
        impl Value for $ty {
            fn save(&self) -> Json { Json::from(self.to_string()) }
            fn restore(value: &Json) -> Option<Self> { value.as_str()?.parse().ok() }
        }
    )*};
}

text_value!(i64, u64);

impl Value for f64 {
    fn save(&self) -> Json {
        self.to_bits().save()
    }
    fn restore(value: &Json) -> Option<Self> {
        Some(Self::from_bits(u64::restore(value)?))
    }
}

impl Value for bool {
    fn save(&self) -> Json {
        Json::from(*self)
    }
    fn restore(value: &Json) -> Option<Self> {
        value.as_bool()
    }
}

impl Value for String {
    fn save(&self) -> Json {
        Json::from(self.as_str())
    }
    fn restore(value: &Json) -> Option<Self> {
        value.as_str().map(str::to_owned)
    }
}

impl<T: Value> Value for Vec<T> {
    fn save(&self) -> Json {
        Json::Array(self.iter().map(Value::save).collect())
    }
    fn restore(value: &Json) -> Option<Self> {
        let Json::Array(values) = value else {
            return None;
        };
        values.iter().map(T::restore).collect()
    }
}

impl<T: Value> Value for Option<T> {
    fn save(&self) -> Json {
        self.as_ref().map_or(Json::Null, Value::save)
    }
    fn restore(value: &Json) -> Option<Self> {
        if value.is_null() {
            Some(None)
        } else {
            T::restore(value).map(Some)
        }
    }
}

/// Reads the snapshot once, accepting it only for the same page and state schema.
#[doc(hidden)]
pub fn restore(schema: &str) -> Option<Json> {
    let data = crate::platform::take_reload_state()?;
    read(&data, schema)
}

fn read(data: &str, schema: &str) -> Option<Json> {
    let mut snapshot = parse(data).ok()?;
    if snapshot.get("schema").as_str()? != schema {
        return None;
    }
    let Json::Object(fields) = &mut snapshot else {
        return None;
    };
    let (_, values) = fields.iter_mut().find(|(key, _)| key == "values")?;
    Some(std::mem::replace(values, Json::Null))
}

#[cfg(target_arch = "wasm32")]
type Snapshot = std::rc::Rc<dyn Fn() -> String>;

#[cfg(target_arch = "wasm32")]
thread_local! {
    static SNAPSHOT: std::cell::RefCell<Option<Snapshot>> = const { std::cell::RefCell::new(None) };
}

/// Registers the currently mounted page, but only when the dev script is present.
#[doc(hidden)]
pub fn watch(schema: &'static str, snapshot: impl Fn() -> Json + 'static) {
    #[cfg(target_arch = "wasm32")]
    if crate::platform::reload_enabled() {
        let snapshot: Snapshot = std::rc::Rc::new(move || {
            Json::object([("schema", Json::from(schema)), ("values", snapshot())]).to_string()
        });
        SNAPSHOT.with_borrow_mut(|current| *current = Some(snapshot.clone()));
        crate::on_cleanup(move || {
            SNAPSHOT.with_borrow_mut(|current| {
                if current
                    .as_ref()
                    .is_some_and(|active| std::rc::Rc::ptr_eq(active, &snapshot))
                {
                    *current = None;
                }
            })
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    let _ = (schema, snapshot);
}

#[cfg(target_arch = "wasm32")]
#[unsafe(no_mangle)]
pub extern "C" fn marteko_dev_snapshot() {
    if let Some(snapshot) = SNAPSHOT.with_borrow(Clone::clone) {
        crate::platform::save_reload_state(&snapshot());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_exact_values_and_rejects_a_different_schema() {
        let numbers = vec![Some(i64::MAX), None, Some(i64::MIN)];
        let text = Json::object([
            ("schema", Json::from("Home/v1")),
            ("values", numbers.save()),
        ])
        .to_string();
        assert_eq!(
            Vec::restore(&read(&text, "Home/v1").unwrap()),
            Some(numbers)
        );
        assert!(read(&text, "Home/v2").is_none());
        assert!(read("not json", "Home/v1").is_none());
        assert_eq!(
            f64::restore(&(-0.0_f64).save()).unwrap().to_bits(),
            (-0.0_f64).to_bits()
        );
    }
}
