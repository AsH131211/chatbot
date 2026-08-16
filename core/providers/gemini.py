from __future__ import annotations

import os
from typing import Generator
from google import genai
from google.genai import types

from core.config import GEMINI_API

_client = None

def _get_client():
    global _client
    if _client is None:
        if not GEMINI_API:
            raise ValueError("Gemini API key is missing. Please set the GEMINI_API environment variable.")
        _client = genai.Client(api_key=GEMINI_API)
    return _client

def convert_messages(openai_messages):
    gemini_contents = []
    system_instruction = None
    
    for msg in openai_messages:
        role = msg["role"]
        content = msg["content"]
        
        if role == "system":
            if system_instruction:
                system_instruction += "\n\n" + content
            else:
                system_instruction = content
        else:
            gemini_role = "model" if role == "assistant" else "user"
            gemini_contents.append(
                types.Content(
                    role=gemini_role,
                    parts=[types.Part.from_text(text=content)]
                )
            )
            
    return gemini_contents, system_instruction

def stream_gemini(messages) -> Generator[str, None, None]:
    client = _get_client()
    contents, system_instruction = convert_messages(messages)
    
    config = types.GenerateContentConfig(
        system_instruction=system_instruction,
        temperature=0.4,
        max_output_tokens=1024,
        automatic_function_calling=types.AutomaticFunctionCallingConfig(disable=True),
    )
    
    models_to_try = ["gemini-3.5-flash-lite", "gemini-3.5-flash"]
    last_err = None
    
    for model_name in models_to_try:
        try:
            response_stream = client.models.generate_content_stream(
                model=model_name,
                contents=contents,
                config=config
            )
            for chunk in response_stream:
                if chunk.text:
                    yield chunk.text
            return
        except Exception as e:
            last_err = e
            continue
            
    raise RuntimeError(f"Gemini API error: {last_err}")

def ask_gemini(messages) -> str:
    return "".join(stream_gemini(messages))
