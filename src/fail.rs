#[macro_export]
macro_rules! fail {
  ($($vars:expr),*) => {
    {
      eprintln!($($vars),*);
      process::exit(1);
    }
  };
}
