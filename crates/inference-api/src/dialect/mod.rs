//! Wire dialects. The canonical model is OpenAI/OpenRouter-shaped; every other
//! dialect is an adapter around it.

pub mod anthropic;
pub mod ollama;
pub mod openai;
pub mod systemone;
