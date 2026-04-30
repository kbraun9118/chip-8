use pixels::{Pixels, SurfaceTexture};
use rand::Rng;
use rand::prelude::SmallRng;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::{DeviceEvent, DeviceId, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{Window, WindowId};

const WIDTH: u32 = 64;
const HEIGHT: u32 = 32;

const EMU_HZ: u64 = 700;
const FRAME_HZ: u64 = 60;
const TIMER_HZ: u64 = 60;

const EMU_STEP: Duration = Duration::from_nanos(1_000_000_000 / EMU_HZ);
const FRAME_STEP: Duration = Duration::from_nanos(1_000_000_000 / FRAME_HZ);
const TIMER_STEP: Duration = Duration::from_nanos(1_000_000_000 / TIMER_HZ);

const FONT_START: usize = 0x50;
const FONT: [u8; 80] = [
    0xF0, 0x90, 0x90, 0x90, 0xF0, // 0
    0x20, 0x60, 0x20, 0x20, 0x70, // 1
    0xF0, 0x10, 0xF0, 0x80, 0xF0, // 2
    0xF0, 0x10, 0xF0, 0x10, 0xF0, // 3
    0x90, 0x90, 0xF0, 0x10, 0x10, // 4
    0xF0, 0x80, 0xF0, 0x10, 0xF0, // 5
    0xF0, 0x80, 0xF0, 0x90, 0xF0, // 6
    0xF0, 0x10, 0x20, 0x40, 0x40, // 7
    0xF0, 0x90, 0xF0, 0x90, 0xF0, // 8
    0xF0, 0x90, 0xF0, 0x10, 0xF0, // 9
    0xF0, 0x90, 0xF0, 0x90, 0x90, // A
    0xE0, 0x90, 0xE0, 0x90, 0xE0, // B
    0xF0, 0x80, 0x80, 0x80, 0xF0, // C
    0xE0, 0x90, 0x90, 0x90, 0xE0, // D
    0xF0, 0x80, 0xF0, 0x80, 0xF0, // E
    0xF0, 0x80, 0xF0, 0x80, 0x80, // F
];

#[derive(Debug, Default)]
struct Timers {
    delay: u8,
    sound: u8,
}

impl Timers {
    fn tick(&mut self) {
        if self.delay > 0 {
            self.delay -= 1;
        }
        if self.sound > 0 {
            self.sound -= 1;
        }
    }
}

const MEMORY_SIZE: usize = 4096;
const REGISTER_SIZE: usize = 16;

const PROGRAM_START: usize = 0x200;

struct App {
    window: Option<Arc<Window>>,
    pixels: Option<Pixels<'static>>,

    last_instant: Instant,
    accumulator: Duration,
    timers_accumulator: Duration,
    timers: Timers,

    memory: [u8; MEMORY_SIZE],
    program_counter: usize,
    index_register: usize,
    stack: Vec<usize>,
    registers: [u8; REGISTER_SIZE],
    keypad: u16,
    rng: SmallRng,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let mut window = Window::default_attributes();
        window.title = "Chip 8".to_string();
        let window = Arc::new(event_loop.create_window(window).unwrap());

        let size = window.inner_size();
        let surface_texture = SurfaceTexture::new(size.width, size.height, window.clone());
        let pixels: Pixels<'static> = Pixels::new(WIDTH, HEIGHT, surface_texture).unwrap();

        self.window = Some(window);
        self.pixels = Some(pixels);
        self.load_font();

        self.window.as_ref().unwrap().request_redraw();
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        _window_id: WindowId,
        event: WindowEvent,
    ) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),

            WindowEvent::Resized(size) => self.resize_surface(size),
            WindowEvent::RedrawRequested => {
                let pixels = self.pixels.as_mut().unwrap();

                if let Err(e) = pixels.render() {
                    eprintln!("render failed: {e}");
                }
            }

            _ => {}
        }
    }

    fn device_event(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _device_id: DeviceId,
        event: DeviceEvent,
    ) {
        let DeviceEvent::Key(key) = event else { return };
        let PhysicalKey::Code(code) = key.physical_key else {
            return;
        };

        let keypad_code = match code {
            KeyCode::Digit1 => 0x1u8,
            KeyCode::Digit2 => 0x2,
            KeyCode::Digit3 => 0x3,
            KeyCode::Digit4 => 0xC,
            KeyCode::KeyQ => 0x4,
            KeyCode::KeyW => 0x5,
            KeyCode::KeyE => 0x6,
            KeyCode::KeyR => 0xD,
            KeyCode::KeyA => 0x7,
            KeyCode::KeyS => 0x8,
            KeyCode::KeyD => 0x9,
            KeyCode::KeyF => 0xE,
            KeyCode::KeyZ => 0xA,
            KeyCode::KeyX => 0x0,
            KeyCode::KeyC => 0xB,
            KeyCode::KeyV => 0xF,
            _ => return,
        };

        if key.state.is_pressed() {
            self.keypad |= 1 << keypad_code;
        } else {
            self.keypad &= !(1 << keypad_code);
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let delta = now - self.last_instant;
        self.last_instant = now;

        self.accumulator += delta;
        self.timers_accumulator += delta;

        let max_accum = FRAME_STEP * 5;
        if self.accumulator > max_accum {
            self.accumulator = max_accum;
        }

        while self.accumulator >= EMU_STEP {
            self.tick_emu();
            self.accumulator -= EMU_STEP;
        }

        while self.timers_accumulator >= TIMER_STEP {
            self.timers_accumulator -= TIMER_STEP;
            self.timers.tick();
        }

        if let Some(w) = &self.window {
            w.request_redraw();
        }
    }
}

impl App {
    fn new() -> Self {
        Self {
            last_instant: Instant::now(),
            accumulator: Duration::ZERO,
            window: None,
            pixels: None,

            timers_accumulator: Duration::ZERO,
            timers: Timers::default(),

            memory: [0; MEMORY_SIZE],
            program_counter: PROGRAM_START,
            index_register: 0,
            stack: Vec::new(),
            registers: [0; REGISTER_SIZE],
            keypad: 0,
            rng: rand::make_rng(),
        }
    }

    fn resize_surface(&mut self, size: PhysicalSize<u32>) {
        if size.width == 0 || size.height == 0 {
            return;
        }
        if let Some(pixels) = &mut self.pixels {
            if let Err(e) = pixels.resize_surface(size.width, size.height) {
                eprintln!("resize_surface failed: {e}");
            }
        }
    }

    fn tick_emu(&mut self) {
        let mut instruction: u16 = 0;
        instruction |= self.memory[self.program_counter] as u16;
        instruction <<= 8;
        instruction |= self.memory[self.program_counter + 1] as u16;
        let x = ((0xF00 & instruction) >> 8) as usize;
        let y = ((0xF0 & instruction) >> 4) as usize;
        let n = 0xF & instruction as u8;
        let nn = 0xFF & instruction as u8;
        let nnn = 0xFFF & instruction as usize;

        self.program_counter += 2;

        match instruction {
            // (00E0) Clear Screen
            0x00E0 => {
                let pixels = self.pixels.as_mut().expect("No pixels instance found");
                let frame = pixels.frame_mut();
                for p in frame.chunks_exact_mut(4) {
                    p[0] = 0;
                    p[1] = 0;
                    p[2] = 0;
                    p[3] = 0xFF;
                }
            }
            // (00EE) Return from subroutine
            0x00EE => {
                self.program_counter = self.stack.pop().expect("No stack to pop from");
            }

            // Jumps
            // (1NNN) Jump
            0x1000..=0x1FFF => {
                self.program_counter = nnn;
            }
            // (2NNN) Jump to subroutine
            0x2000..=0x2FFF => {
                self.stack.push(self.program_counter);
                self.program_counter = nnn;
            }

            // Skips
            // (3XNN) Skip one if VX == NN
            0x3000..=0x3FFF => {
                if self.registers[x] == nn {
                    self.program_counter += 2;
                }
            }
            // (4XNN) Skip one if VX != NN
            0x4000..=0x4FFF => {
                if self.registers[x] != nn {
                    self.program_counter += 2;
                }
            }
            // (5XY0) Skips one if VX == VY
            0x5000..=0x5FFF => {
                if self.registers[x] == self.registers[y] {
                    self.program_counter += 2;
                }
            }
            // (9XY0) Skips one if VX != VY
            0x9000..=0x9FFF => {
                if self.registers[x] != self.registers[y] {
                    self.program_counter += 2;
                }
            }

            // (6XNN) Set VX = NN
            0x6000..=0x6FFF => {
                self.registers[x] = nn;
            }
            // (7XNN) Add VX += NN
            0x7000..=0x7FFF => {
                let (out, _) = self.registers[x].overflowing_add(nn);
                self.registers[x] = out;
            }

            // Arithmetic operations
            0x8000..=0x8FFF => {
                let math_instruction = instruction & 0xF;
                match math_instruction {
                    // (8XY0) VX = VY
                    0x0 => {
                        self.registers[x] = self.registers[y];
                    }
                    // (8XY1) VX |= VY
                    0x1 => {
                        self.registers[x] |= self.registers[y];
                        self.registers[0xF] = 0;
                    }
                    // (8XY2) VX &= VY
                    0x2 => {
                        self.registers[x] &= self.registers[y];
                        self.registers[0xF] = 0;
                    }
                    // (8XY3) VX ^= VY
                    0x3 => {
                        self.registers[x] ^= self.registers[y];
                        self.registers[0xF] = 0;
                    }
                    // (8XY4) VX += VY (affects VF)
                    0x4 => {
                        let (out, overflow) = self.registers[x].overflowing_add(self.registers[y]);
                        self.registers[x] = out;
                        self.registers[0xF] = if overflow { 1 } else { 0 };
                    }
                    // (8XY5) VX = VX - VY (affects VF)
                    0x5 => {
                        let (out, overflow) = self.registers[x].overflowing_sub(self.registers[y]);
                        self.registers[x] = out;
                        self.registers[0xF] = if overflow { 0 } else { 1 };
                    }
                    // (8XY7) VX = VY - VX
                    0x7 => {
                        let (out, overflow) = self.registers[y].overflowing_sub(self.registers[x]);
                        self.registers[x] = out;
                        self.registers[0xF] = if overflow { 0 } else { 1 };
                    }
                    // TODO: implement the ignore
                    // (8XY6) Shift right (configurable to set from VY or ignore)
                    0x6 => {
                        if !cfg!(feature = "shift_set") {
                            self.registers[x] = self.registers[y];
                        }
                        let no_overflow = self.registers[x] & 1 == 0;
                        self.registers[x] >>= 1;
                        self.registers[0xF] = if no_overflow { 0 } else { 1 };
                    }
                    // (8XY6) Shift left (configurable to set from VY or ignore)
                    0xE => {
                        if !cfg!(feature = "shift_set") {
                            self.registers[x] = self.registers[y];
                        }
                        let no_overflow = self.registers[x] & 0x80 == 0;
                        self.registers[x] <<= 1;
                        self.registers[0xF] = if no_overflow { 0 } else { 1 };
                    }
                    v => panic!("Invalid arithmetic operation: {}", v),
                }
            }

            // (ANNN) Set Index
            0xA000..=0xAFFF => {
                self.index_register = nnn;
            }
            // TODO: Update this to be configurable
            // (BNNN) Jump with offset
            0xB000..=0xBFFF => {
                self.program_counter = nnn + self.registers[0] as usize;
            }
            // (CXNN) Random
            0xC000..=0xCFFF => self.registers[x] = self.rng.next_u32() as u8 & nn,
            // (DXYN) Display
            0xD000..=0xDFFF => {
                let pixels = self.pixels.as_mut().expect("No pixels instance found");
                let frame = pixels.frame_mut();

                let x0 = self.registers[x] as u32 % WIDTH;
                let y0 = self.registers[y] as u32 % HEIGHT;

                self.registers[0xF] = 0;

                for row in 0..n {
                    let sprite = self.memory[self.index_register + row as usize];
                    let y = y0 + row as u32;
                    if cfg!(feature = "clip_sprites") && y >= HEIGHT {
                        break;
                    }
                    let y = y % HEIGHT;

                    for bit in 0..8 {
                        if (sprite & (0x80 >> bit)) == 0 {
                            continue; // <-- critical
                        }

                        let x = x0 + bit;
                        if cfg!(feature = "clip_sprites") && x >= WIDTH {
                            break;
                        }
                        let x = x % WIDTH;
                        let idx = ((y * WIDTH + x) * 4) as usize;

                        let was_on = frame[idx] != 0;

                        if was_on {
                            self.registers[0xF] = 1;
                        }

                        let now_on = !was_on;
                        frame[idx] = if now_on { 0xFF } else { 0x00 };
                        frame[idx + 1] = frame[idx];
                        frame[idx + 2] = frame[idx];
                        frame[idx + 3] = 0xFF;
                    }
                }
            }

            // (EX**)
            0xE000..=0xEFFF => {
                let ex_instruction = instruction & 0xFF;
                match ex_instruction {
                    // (EX9E) Skip if Key corresponding to VX is pressed
                    0x9E => {
                        if self.is_pressed(self.registers[x]) {
                            self.program_counter += 2;
                        }
                    }
                    // (EXA1) Skip if Kye corresponding to VX is NOT pressed
                    0xA1 => {
                        if !self.is_pressed(self.registers[x]) {
                            self.program_counter += 2;
                        }
                    }
                    v => panic!("Invalid EX** instruction: {v}"),
                }
            }

            // (FX**)
            0xF000..=0xFFFF => {
                let fx_instruction = instruction & 0xFF;
                match fx_instruction {
                    // (FX07) VX = delay timer
                    0x07 => {
                        self.registers[x] = self.timers.delay;
                    }
                    // (FX15) delay timer = VX
                    0x15 => {
                        self.timers.delay = self.registers[x];
                    }
                    // (FX18) sound timer = VX
                    0x18 => {
                        self.timers.sound = self.registers[x];
                    }
                    // (FX1E) I += VX
                    0x1E => {
                        self.index_register += self.registers[x] as usize;
                        if self.index_register >= MEMORY_SIZE {
                            self.registers[0xF] = 1;
                            self.index_register &= MEMORY_SIZE - 1;
                        }
                    }
                    // (FX0A) Get Key - blocks until key pressed then stores in VX
                    0x0A => {
                        if self.keypad == 0 {
                            self.program_counter -= 2;
                            return;
                        }
                        for i in 0..0xF {
                            if self.keypad & (1 << i) != 0 {
                                self.registers[x] = i;
                                return;
                            }
                        }
                    }
                    // (FX29) Font Character
                    0x29 => {
                        let char_offset = self.registers[x] & 0xF;
                        self.index_register = FONT_START + (char_offset as usize * 5);
                    }
                    // (FX33) Binary-coded decimal conversion
                    0x33 => {
                        let input = self.registers[x];
                        self.memory[self.index_register] = input / 100;
                        self.memory[self.index_register + 1] = (input / 10) % 10;
                        self.memory[self.index_register + 2] = input % 10;
                    }
                    // (FX55) Store V0..=Vx to I0..=IX
                    0x55 => {
                        for i in 0..=x {
                            self.memory[self.index_register + i] = self.registers[i];
                        }
                        if cfg!(feature = "mem_increment") {
                            self.index_register += x + 1;
                        }
                    }
                    // (FX65) Load V0..=VX to I0..=IX
                    0x65 => {
                        for i in 0..=x {
                            self.registers[i] = self.memory[self.index_register + i];
                        }
                        if cfg!(feature = "mem_increment") {
                            self.index_register += x + 1;
                        }
                    }
                    // v => panic!("Invalid FX** instruction: {v}"),
                    _ => (),
                }
            }

            // Execute machine language routine (Not implemented)
            0x0000..=0x0FFF => panic!("Machine language routine not implemented"),
        }
    }

    fn load_font(&mut self) {
        self.memory[FONT_START..FONT_START + FONT.len()].copy_from_slice(&FONT);
    }

    fn load_program<P: AsRef<Path>>(&mut self, path: P) {
        let mut file = File::open(path).expect("failed to open file");
        let mut program_buffer = Vec::new();
        file.read_to_end(&mut program_buffer)
            .expect("failed to read file");
        self.memory[PROGRAM_START..PROGRAM_START + program_buffer.len()]
            .copy_from_slice(&program_buffer);
    }

    #[inline]
    fn is_pressed(&self, keypad_code: u8) -> bool {
        self.keypad & (1 << keypad_code) != 0
    }
}

fn main() {
    let event_loop = EventLoop::new().unwrap();
    event_loop.set_control_flow(ControlFlow::Poll);
    let mut app = App::new();

    app.load_program("./roms/br8kout.ch8");

    event_loop.run_app(&mut app).unwrap();
}
