use autobees::agent::memory::Memory;
use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let memory = Memory::open_with_mode(Path::new("data/autobees.sqlite"), "paper")?;
    
    // Load shadow window
    let shadow = memory.load_shadow();
    println!("Shadow window loaded: {:?}", shadow.is_some());
    
    if let Some(window) = shadow {
        println!("  Version: {}", window.version);
        println!("  Decisions: {}", window.decisions);
        println!("  Max: {}", window.max);
        println!("  Fidelity: {}", window.fidelity);
        println!("  Live actions: {}", window.live.len());
        println!("  Cand actions: {}", window.cand.len());
        println!("  Is current fidelity: {}", window.is_current_fidelity());
        println!("  Is full: {}", window.is_full());
    }
    
    // Load active playbook
    let active = memory.current_playbook()?;
    println!("\nActive playbook: v{}", active.version);
    
    Ok(())
}