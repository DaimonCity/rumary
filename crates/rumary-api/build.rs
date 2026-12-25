fn main() {
    // Миграции встраиваются в бинарник: без этого cargo не заметит новый файл.
    println!("cargo:rerun-if-changed=migrations");
}
