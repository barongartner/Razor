//! Compile WGSL files on the real device and print any errors, without rebuilding the crates
//! that embed them. `wgsl_check a.wgsl b.wgsl+c.wgsl` (a `+` joins files into one module,
//! for snippets that are appended to a main shader).

fn main() {
    let gpu = razor_gpu::open(None).expect("gpu");
    let mut bad = 0;
    for arg in std::env::args().skip(1) {
        let src: String = arg.split('+').map(|p| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{p}: {e}"))).collect::<Vec<_>>().join("\n");
        let scope = gpu.device.push_error_scope(razor_gpu::wgpu::ErrorFilter::Validation);
        let _m = gpu.device.create_shader_module(razor_gpu::wgpu::ShaderModuleDescriptor { label: Some(&arg), source: razor_gpu::wgpu::ShaderSource::Wgsl(src.into()) });
        match pollster::block_on(scope.pop()) {
            Some(e) => {
                bad += 1;
                println!("FAIL {arg}\n{e}");
            }
            None => println!("ok   {arg}"),
        }
    }
    std::process::exit(if bad > 0 { 1 } else { 0 });
}
